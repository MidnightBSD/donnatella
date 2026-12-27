//! GStreamer playback for media resources fetched by Donnatella.
use std::sync::{mpsc, Arc, Mutex};

use donnatella_dom::{Document, NodeId};
use donnatella_net::{Client, Url};
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app::{AppSink, AppSrc, AppSrcCallbacks, AppStreamType};
use gstreamer_video::{prelude::VideoFrameExt, VideoFrameRef, VideoInfo};
use gtk4::{gdk, glib, graphene, prelude::*};

use crate::form_state::disclosure_visible;

mod captions;

#[derive(PartialEq, Eq)]
pub(crate) struct Request {
    pub(crate) node: NodeId,
    urls: Vec<Url>,
    kind: Kind,
    muted: bool,
    looped: bool,
    pub(crate) caption_source: Option<captions::Source>,
}

impl Request {
    pub(crate) fn current(&self, doc: &Document) -> Option<Self> {
        let current = request(doc, self.node)?;
        self.same_resource(&current).then_some(current)
    }

    pub(crate) fn same_resource(&self, other: &Self) -> bool {
        self.node == other.node && self.urls == other.urls && self.kind == other.kind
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
    if !embedded && !doc.has_attribute(node, "controls") {
        return None;
    }
    let origin = Url::parse(doc.url.as_deref()?).ok()?;
    let base = donnatella_render::resolve_document_base(doc, Some(&origin)).unwrap_or_else(|| origin.clone());
    let source = |value: &str| {
        let url = base.join(value.trim()).ok()?;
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
        node,
        urls,
        kind,
        muted: doc.has_attribute(node, "muted"),
        looped: doc.has_attribute(node, "loop"),
        caption_source: if !embedded && kind == Kind::Video {
            captions::default_track(doc, node)
        } else {
            None
        },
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
        cookies: Some(crate::store()),
        ..Client::default()
    };
    for url in &request.urls {
        let body = match url.scheme() {
            "http" | "https" => donnatella_net::fetch_http_with(&client, &url.to_string()),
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

#[derive(Clone)]
pub(crate) struct ClockSample {
    pub(crate) request: Arc<Request>,
    pub(crate) seconds: f64,
    pub(crate) playing: bool,
    pub(crate) ended: bool,
}

impl ClockSample {
    pub(crate) fn same_state(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.request, &other.request) && self.seconds == other.seconds
            && self.playing == other.playing && self.ended == other.ended
    }
}

pub(crate) struct Player {
    pipeline: gst::Element,
    sink: AppSink,
    pub(crate) request: Arc<Request>,
    pub(crate) bounds: [f64; 4],
    pub(crate) texture: Option<gdk::MemoryTexture>,
    pub(crate) playing: bool,
    kind: Kind,
    looped: bool,
    ended: bool,
    position: Option<gst::ClockTime>,
    caption_source: Option<captions::Source>,
    pending_captions: Option<captions::Fetch>,
    captions: Vec<captions::Cue>,
    caption_text: String,
}

impl Player {
    pub(crate) fn start(
        request: Arc<Request>,
        bytes: Vec<u8>,
        bounds: [f64; 4],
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
        let mut player = Self {
            pipeline,
            sink,
            request: request.clone(),
            bounds,
            texture: None,
            playing: false,
            kind: request.kind,
            looped: request.looped,
            ended: false,
            position: None,
            caption_source: None,
            pending_captions: None,
            captions: Vec::new(),
            caption_text: String::new(),
        };
        player.toggle()?;
        player.set_caption_source(request.caption_source.clone());
        Ok(player)
    }

    pub(crate) fn set_caption_source(&mut self, selected: Option<captions::Source>) {
        if self.caption_source == selected {
            return;
        }
        self.pending_captions = None;
        self.caption_text.clear();
        self.captions.clear();
        self.caption_source = selected.clone();
        self.pending_captions = selected.map(captions::Fetch::start);
    }

    pub(crate) fn toggle(&mut self) -> Result<(), String> {
        if self.ended {
            self.pipeline
                .seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::ZERO)
                .map_err(|error| error.to_string())?;
            self.ended = false;
        }
        let next = if self.playing {
            gst::State::Paused
        } else {
            gst::State::Playing
        };
        self.pipeline
            .set_state(next)
            .map_err(|error| error.to_string())?;
        self.playing = !self.playing;
        Ok(())
    }

    pub(crate) fn snapshot(&self, snapshot: &gtk4::Snapshot, widget: &impl IsA<gtk4::Widget>) {
        let [x, y, width, height] = self.bounds.map(|value| value as f32);
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let bounds = graphene::Rect::new(x, y, width, height);
        snapshot.push_clip(&bounds);
        if self.kind == Kind::Audio || self.texture.is_some() {
            snapshot.append_color(&gdk::RGBA::BLACK, &bounds);
        }
        if let Some(texture) = &self.texture {
            let natural_width = texture.width() as f32;
            let natural_height = texture.height() as f32;
            let scale = (width / natural_width).min(height / natural_height);
            let draw_width = natural_width * scale;
            let draw_height = natural_height * scale;
            snapshot.append_texture(
                texture,
                &graphene::Rect::new(
                    x + (width - draw_width) / 2.0,
                    y + (height - draw_height) / 2.0,
                    draw_width,
                    draw_height,
                ),
            );
        }
        let bar = if self.kind == Kind::Audio {
            height
        } else {
            height.min(28.0)
        };
        let top = y + height - bar;
        if !self.caption_text.is_empty() && width > 24.0 && top > y + 8.0 {
            let layout = widget.create_pango_layout(Some(&self.caption_text));
            let font_size = (height / 12.0).clamp(11.0, 24.0);
            let mut font = gtk4::pango::FontDescription::from_string("Sans");
            font.set_absolute_size(f64::from(font_size) * f64::from(gtk4::pango::SCALE));
            layout.set_font_description(Some(&font));
            layout.set_width(((width - 24.0) * gtk4::pango::SCALE as f32) as i32);
            layout.set_height(-3);
            layout.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            layout.set_alignment(gtk4::pango::Alignment::Center);
            layout.set_wrap(gtk4::pango::WrapMode::WordChar);
            let (_, logical) = layout.pixel_extents();
            let layout_x = x + 12.0;
            let text_left = layout_x + logical.x() as f32;
            let text_width = logical.width() as f32;
            let text_height = logical.height() as f32;
            let text_top = (top - text_height - 8.0).max(y);
            snapshot.append_color(
                &gdk::RGBA::new(0.0, 0.0, 0.0, 0.8),
                &graphene::Rect::new(text_left - 6.0, text_top - 2.0, text_width + 12.0, text_height + 4.0),
            );
            snapshot.save();
            snapshot.translate(&graphene::Point::new(layout_x, text_top - logical.y() as f32));
            snapshot.append_layout(&layout, &gdk::RGBA::WHITE);
            snapshot.restore();
        }
        snapshot.append_color(
            &gdk::RGBA::new(0.12, 0.12, 0.12, 0.82),
            &graphene::Rect::new(x, top, width, bar),
        );
        let label = widget.create_pango_layout(Some(if self.playing { "Ⅱ" } else { "▶" }));
        let (_, label_height) = label.pixel_size();
        snapshot.save();
        snapshot.translate(&graphene::Point::new(
            x + 8.0,
            top + (bar - label_height as f32) / 2.0,
        ));
        snapshot.append_layout(&label, &gdk::RGBA::WHITE);
        snapshot.restore();
        snapshot.pop();
    }

    pub(crate) fn clock(&self) -> Option<ClockSample> {
        self.position.map(|position| ClockSample {
            request: self.request.clone(),
            seconds: position.nseconds() as f64 / 1_000_000_000.0,
            playing: self.playing,
            ended: self.ended,
        })
    }

    pub(crate) fn update(&mut self) -> Result<bool, String> {
        let mut redraw = false;
        if let Some(bus) = self.pipeline.bus() {
            while let Some(message) = bus.pop() {
                match message.view() {
                    gst::MessageView::Error(error) => return Err(error.error().to_string()),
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
        if let Some(texture) = self
            .sink
            .try_pull_sample(gst::ClockTime::ZERO)
            .as_ref()
            .and_then(video_texture)
        {
            self.texture = Some(texture);
            redraw = true;
        }
        if let Some(receiver) = &self.pending_captions {
            match receiver.try_recv() {
                Ok(cues) => {
                    self.captions = cues.unwrap_or_default();
                    self.pending_captions = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.pending_captions = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        self.position = self.pipeline.query_position::<gst::ClockTime>().or(self.position);
        if !self.captions.is_empty() {
            let text = if self.ended {
                String::new()
            } else {
                self.position.map_or_else(String::new, |time| captions::active_text(&self.captions, time.mseconds()))
            };
            if text != self.caption_text {
                self.caption_text = text;
                redraw = true;
            }
        }
        Ok(redraw)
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
    fn object_and_embed_media_keep_fallback_links_and_reject_unsupported_types() {
        let mut doc = donnatella_html::parse("<object id=o type='video/webm; codecs=vp8' data='movie.webm'><span id=s>Play</span><a id=a href='fallback'>Fallback</a></object><embed id=e type='audio/ogg' src='sound.ogg'><object id=u type='application/pdf' data='x.pdf'>PDF</object><embed id=bad type='video/webm' src='file:///tmp/x.webm'>");
        doc.url = Some("https://example.test/page".into());
        let object = request(&doc, doc.get_element_by_id("s").unwrap()).unwrap();
        assert!(object.kind == Kind::Video);
        assert_eq!(
            object.urls[0].to_string(),
            "https://example.test/movie.webm"
        );
        assert!(request(&doc, doc.get_element_by_id("a").unwrap()).is_none());
        assert!(
            request(&doc, doc.get_element_by_id("e").unwrap())
                .unwrap()
                .kind
                == Kind::Audio
        );
        assert!(request(&doc, doc.get_element_by_id("u").unwrap()).is_none());
        assert!(request(&doc, doc.get_element_by_id("bad").unwrap()).is_none());
    }
}
