//! The donnatella web view: a custom GTK4 widget that owns the page pipeline
//! (fetch -> parse -> CSS -> JS -> layout -> cairo/pango render) and paints
//! the resulting surface.

use crate::table_accessibility::{Table, TableWidget};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
#[cfg(feature = "media")]
use std::sync::Arc;
use std::time::Instant;

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

/// One loaded page's state (kept on the UI side after the worker finishes).
pub struct PageState {
    /// The thread running this page's scripts, once it has been painted.
    pub(crate) live: Option<crate::LivePage>,
    pub url: String,
    pub title: String,
    pub history: Vec<String>,
    pub history_pos: usize,
    pub(crate) loading_document: bool,
    pub(crate) pending_fragment_scroll: Option<crate::FragmentScroll>,
    pub html: String,
    pub character_encoding: &'static str,
    pub content_type: String,
    pub last_width: std::cell::Cell<f64>,
    /// Visible viewport height (scrolled-window allocation); used to
    /// resolve percentage heights. 0 = unknown.
    pub viewport_height: std::cell::Cell<f64>,
    pub device_pixel_ratio: Cell<f64>,
    pub tab_id: usize,
    /// Fetched author CSS (inline <style> + <link> contents), cached so
    /// resize re-renders don't re-fetch. Arc<Mutex> so worker threads can
    /// share it (Rc is not Send).
    pub css_cache: std::sync::Arc<std::sync::Mutex<String>>,
    /// Fetched external scripts (resolved URL -> source), cached likewise.
    pub js_cache: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    /// Decoded images (resolved URL -> image, None = failed), cached.
    pub img_cache: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, Option<donnatella_render::DecodedImageResource>>>>,
    /// Width waiting for the debounced resize re-render.
    pub pending_width: Cell<Option<f64>>,
    pub resize_scheduled: Cell<bool>,
    /// Monotonic render generation; stale worker results are dropped.
    pub render_seq: Cell<u64>,
    /// (version, post-script DOM snapshot) shared with the devtools DOM
    /// inspector. Filled by the render worker after JS runs.
    pub dom: std::sync::Arc<std::sync::Mutex<(u64, Option<donnatella_dom::Document>)>>,
    /// Laid-out box tree of the last render, shared for hit testing
    /// (link clicks, devtools hover). Filled by the render worker.
    pub tree: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<donnatella_layout::BoxTree>>>>,
    pub(crate) frames: std::sync::Arc<std::sync::Mutex<crate::frames::FrameState>>,
    pub(crate) frame_focus: Option<crate::frames::Focus>,
    pub(crate) forms: crate::form_state::FormState,
    pub(crate) keyboard_tip: Option<gtk4::Popover>,
    pub(crate) datalist: Option<crate::form_widgets::DatalistPopup>,
    /// Sequence of the most recently requested navigation.
    pub(crate) navigation_seq: u64,
    /// Child browsing contexts created by ordinary `<iframe>` elements.
    pub(crate) iframe_frames: std::sync::Arc<std::sync::Mutex<crate::frames::FrameState>>,
    pub(crate) scrollbar_drag: Option<crate::frame_scroll::ScrollbarDrag>,
    pub(crate) divider_drag: Option<crate::frames::DividerDrag>,
    pub(crate) range_pointer: Option<crate::RangePointer>,
    pub(crate) pointer_sequence: u64,
    pub(crate) dialog_pointer_down: Option<crate::dialog_input::PointerDown>,

}

impl PageState {
    pub(crate) fn child_frames(
        &self,
        focus: crate::frames::Focus,
    ) -> &std::sync::Mutex<crate::frames::FrameState> {
        match focus {
            crate::frames::Focus::Frameset(_) => &self.frames,
            crate::frames::Focus::Inline(_) => &self.iframe_frames,
        }
    }
}

struct BlinkFrame {
    texture: gtk4::gdk::Texture,
    started: Instant,
    hidden: bool,
}

pub struct WebViewImp {
    /// Rendered page as a gdk texture (uploaded from the cairo surface).
    pub texture: RefCell<Option<gtk4::gdk::Texture>>,
    blink: RefCell<Option<BlinkFrame>>,
    #[cfg(feature = "media")]
    media: RefCell<Option<crate::media::Player>>,
    #[cfg(feature = "media")]
    media_request: RefCell<Option<crate::media::PendingLoad>>,
    #[cfg(feature = "media")]
    pending_play: RefCell<Option<(Arc<crate::media::Request>, u64)>>,
    #[cfg(feature = "media")]
    pending_seek: RefCell<Option<(Arc<crate::media::Request>, donnatella_js::MediaSeek)>>,
    #[cfg(feature = "media")]
    media_results: RefCell<Vec<crate::media::MediaResult>>,
    table_models: RefCell<Vec<Table>>,
    table_widgets: RefCell<Vec<TableWidget>>,
    pub content_height: Cell<i32>,
    /// natural content width (may exceed the visible viewport → horizontal
    /// scrollbar)
    pub content_width: Cell<i32>,
    pub page: RefCell<Option<Rc<RefCell<PageState>>>>,
    pub url: Cell<String>,
    pub resize_handler: RefCell<Option<Box<dyn Fn(i32)>>>,
    /// Click handler (widget coordinates), set by the app for link/form nav.
    pub click_handler: RefCell<Option<Box<dyn Fn(f64, f64)>>>,
    /// Pointer-release handler in widget coordinates.
    pub release_handler: RefCell<Option<Box<dyn Fn(f64, f64)>>>,
    /// Pointer-motion handler (widget coordinates), set for hover previews.
    pub motion_handler: RefCell<Option<Box<dyn Fn(f64, f64)>>>,
}

impl Default for WebViewImp {
    fn default() -> Self {
        Self {
            texture: RefCell::new(None),
            blink: RefCell::new(None),
            #[cfg(feature = "media")]
            media: RefCell::new(None),
            #[cfg(feature = "media")]
            media_request: RefCell::new(None),
            #[cfg(feature = "media")]
            pending_play: RefCell::new(None),
            #[cfg(feature = "media")]
            pending_seek: RefCell::new(None),
            #[cfg(feature = "media")]
            media_results: RefCell::new(Vec::new()),
            table_models: RefCell::default(),
            table_widgets: RefCell::default(),
            content_height: Cell::new(0),
            content_width: Cell::new(0),
            page: RefCell::new(None),
            url: Cell::new(String::new()),
            resize_handler: RefCell::new(None),
            click_handler: RefCell::new(None),
            release_handler: RefCell::new(None),
            motion_handler: RefCell::new(None),
        }
    }
}

mod imp {
    use super::*;

    #[glib::object_subclass]
    impl ObjectSubclass for WebViewImp {
        const NAME: &'static str = "DonnatellaWebView";
        type Type = super::WebView;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for WebViewImp {
        fn dispose(&self) {
            #[cfg(feature = "media")]
            self.media.take();
            for table in self.table_widgets.take() {
                table.unparent();
            }
        }
    }

    impl WidgetImpl for WebViewImp {
        fn measure(
            &self,
            orientation: gtk4::Orientation,
            _for_size: i32,
        ) -> (i32, i32, i32, i32) {
            if orientation == gtk4::Orientation::Vertical {
                let h = self.content_height.get().max(1);
                (h, h, -1, -1)
            } else {
                // horizontal: the natural content width, so the
                // ScrolledWindow shows a scrollbar when content overflows
                let w = self.content_width.get().max(1);
                (w, w, -1, -1)
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(h) = &*self.resize_handler.borrow() {
                if width > 0 {
                    h(width);
                }
            }
            self.parent_size_allocate(width, height, baseline);
            for table in self.table_widgets.borrow().iter() {
                table.allocate();
            }
            let mut child = self.obj().first_child();
            while let Some(widget) = child {
                child = widget.next_sibling();
                if let Ok(popover) = widget.downcast::<gtk4::Popover>() {
                    popover.present();
                }
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let obj = self.obj();
            let w = gtk4::prelude::WidgetExt::width(&*obj);
            let h = gtk4::prelude::WidgetExt::height(&*obj);
            if w <= 0 || h <= 0 {
                return;
            }
            // White background for the whole widget (page background).
            snapshot.append_color(
                &gtk4::gdk::RGBA::new(1.0, 1.0, 1.0, 1.0),
                &gtk4::graphene::Rect::new(0.0, 0.0, w as f32, h as f32),
            );
            let visible = self.texture.borrow();
            let alternate = self.blink.borrow();
            let frame = alternate.as_ref().filter(|frame| frame.hidden).map(|frame| &frame.texture);
            if let Some(tex) = frame.or(visible.as_ref()) {
                // Draw the page at its natural size (1:1 pixels): the texture
                // is rendered at the current widget width, and the widget may
                // be taller than the page (e.g. fullscreen) — stretching the
                // texture to the widget rect would distort the text.
                // Anything past the widget bounds is clipped by GTK.
                let tw = tex.width() as f32;
                let th = tex.height() as f32;
                snapshot.append_texture(tex, &gtk4::graphene::Rect::new(0.0, 0.0, tw, th));
            }
            #[cfg(feature = "media")]
            if let Some(player) = self.media.borrow().as_ref() {
                player.snapshot(snapshot, &*obj);
            }
            if obj.has_focus() {
                let focus = obj.page().and_then(|page| crate::focused_frame_rects(&page));
                if let Some((bounds, rects)) = focus {
                    let rect = |[x, y, width, height]: [f64; 4]| {
                        gtk4::graphene::Rect::new(x as f32, y as f32, width as f32, height as f32)
                    };
                    let color = gtk4::gdk::RGBA::new(0.15, 0.45, 1.0, 1.0);
                    snapshot.push_clip(&rect(bounds));
                    for bounds in rects {
                        let outline = gtk4::gsk::RoundedRect::from_rect(rect(bounds), 0.0);
                        snapshot.append_border(&outline, &[2.0; 4], &[color; 4]);
                    }
                    snapshot.pop();
                }
            }
        }
    }
}

glib::wrapper! {
    /// A widget that displays one donnatella-rendered page.
    pub struct WebView(ObjectSubclass<WebViewImp>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl WebView {
    pub fn new() -> Self {
        let obj: Self = glib::Object::new();
        // focusable so the enclosing ScrolledWindow's key bindings
        // (arrows, Page Up/Down, Home/End) scroll the page
        obj.set_focusable(true);
        obj.connect_has_focus_notify(|widget| widget.queue_draw());
        {
            let weak = obj.downgrade();
            let click = gtk4::GestureClick::new();
            click.connect_pressed(move |_, _, x, y| {
                if let Some(w) = weak.upgrade() {
                    w.grab_focus();
                    if let Some(h) = &*w.imp().click_handler.borrow() {
                        h(x, y);
                    }
                }
            });
            let weak = obj.downgrade();
            click.connect_released(move |_, _, x, y| {
                if let Some(w) = weak.upgrade() {
                    if let Some(handler) = &*w.imp().release_handler.borrow() {
                        handler(x, y);
                    }
                }
            });
            obj.add_controller(click);
        }
        {
            let weak = obj.downgrade();
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_motion(move |_, x, y| {
                if let Some(w) = weak.upgrade() {
                    if let Some(h) = &*w.imp().motion_handler.borrow() {
                        h(x, y);
                    }
                }
            });
            obj.add_controller(motion);
        }
        obj
    }

    /// Called when the user clicks at widget coordinates `(x, y)`.
    pub fn set_click_handler(&self, f: Box<dyn Fn(f64, f64)>) {
        *self.imp().click_handler.borrow_mut() = Some(f);
    }

    pub fn set_release_handler(&self, f: Box<dyn Fn(f64, f64)>) {
        *self.imp().release_handler.borrow_mut() = Some(f);
    }

    /// Called when the pointer moves to widget coordinates `(x, y)`.
    pub fn set_motion_handler(&self, f: Box<dyn Fn(f64, f64)>) {
        *self.imp().motion_handler.borrow_mut() = Some(f);
    }

    pub(crate) fn set_accessible_tables(&self, tables: Vec<Table>) {
        let imp = self.imp();
        if *imp.table_models.borrow() == tables {
            return;
        }
        for table in imp.table_widgets.take() {
            table.unparent();
        }
        let mut widgets = imp.table_widgets.borrow_mut();
        for table in &tables {
            let widget = TableWidget::new(table);
            widget.parent(self);
            widgets.push(widget);
        }
        imp.table_models.replace(tables);
        self.queue_allocate();
    }

    /// Store a freshly rendered page: upload premultiplied-BGRA pixels to a
    /// gdk texture and size the widget to the content height.
    pub fn show_pixels(&self, pixels: Vec<u8>, width: i32, height: i32, blink_pixels: Option<Vec<u8>>) {
        let texture = |pixels| {
            // Cairo ARGB32 on little-endian is premultiplied BGRA.
            let bytes = glib::Bytes::from_owned(pixels);
            gtk4::gdk::MemoryTexture::new(
                width,
                height,
                gtk4::gdk::MemoryFormat::B8g8r8a8Premultiplied,
                &bytes,
                width as usize * 4,
            ).upcast()
        };
        self.imp().texture.replace(Some(texture(pixels)));
        let mut blink = self.imp().blink.borrow_mut();
        *blink = blink_pixels.map(|pixels| {
            let (started, hidden) = blink.as_ref().map_or_else(
                || (Instant::now(), false),
                |frame| (frame.started, frame.hidden),
            );
            BlinkFrame { texture: texture(pixels), started, hidden }
        });
        drop(blink);
        self.imp().content_height.set(height);
        self.imp().content_width.set(width);
        self.set_size_request(width, height);
        self.queue_resize();
        self.queue_draw();
    }

    pub(crate) fn clear_blink(&self) {
        if self.imp().blink.take().is_some_and(|frame| frame.hidden) {
            self.queue_draw();
        }
    }

    pub(crate) fn update_blink(&self, now: Instant) {
        let mut blink = self.imp().blink.borrow_mut();
        let Some(frame) = blink.as_mut().filter(|_| self.is_mapped()) else { return };
        let hidden = now.saturating_duration_since(frame.started).as_millis() / 500 % 2 != 0;
        if frame.hidden != hidden {
            frame.hidden = hidden;
            self.queue_draw();
        }
    }

    /// Called (on the UI thread) whenever the allocated width changes.
    pub fn set_resize_handler(&self, f: Box<dyn Fn(i32)>) {
        *self.imp().resize_handler.borrow_mut() = Some(f);
    }

    pub fn set_page(&self, page: Rc<RefCell<PageState>>) {
        self.imp().url.replace(page.borrow().url.clone());
        self.imp().page.replace(Some(page));
    }

    pub fn page(&self) -> Option<Rc<RefCell<PageState>>> {
        self.imp().page.borrow().clone()
    }
}

impl Default for WebView {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "media")]
impl WebView {
    pub(crate) fn clear_media(&self) {
        self.imp().media.take();
        self.imp().media_request.take();
        self.imp().pending_play.take();
        self.imp().pending_seek.take();
        self.imp().media_results.take();
        self.queue_draw();
    }

    pub(crate) fn begin_script_play(&self, request: &Arc<crate::media::Request>, id: u64) -> bool {
        self.complete_play_if(|_| true, Err(("AbortError", "Playback was superseded".into())));
        self.imp().pending_play.replace(Some((request.clone(), id)));
        let mut media = self.imp().media.borrow_mut();
        if let Some(player) = media.as_mut().filter(|player| player.request.same_resource(request)) {
            self.cancel_load();
            if let Err(error) = player.set_playing(true) {
                self.fail_play(request, "NotSupportedError", error);
            }
            return false;
        }
        drop(media);
        self.begin_request(request, true)
    }

    pub(crate) fn begin_script_seek(&self, request: &Arc<crate::media::Request>, seek: donnatella_js::MediaSeek) -> bool {
        self.cancel_seek_if(|pending| !pending.same_resource(request));
        self.imp().pending_seek.replace(Some((request.clone(), seek)));
        let mut media = self.imp().media.borrow_mut();
        if let Some(player) = media.as_mut().filter(|player| player.request.same_resource(request)) {
            player.queue_seek(seek);
            return false;
        }
        drop(media);
        self.begin_request(request, false)
    }

    pub(crate) fn script_pause(&self, node: donnatella_dom::NodeId) {
        self.complete_play_if(|request| request.node == node,
            Err(("AbortError", "Playback was interrupted by pause()".into())));
        let mut pending = self.imp().media_request.borrow_mut();
        if let Some(load) = pending.as_mut().filter(|load| load.request.node == node) {
            if self.imp().pending_seek.borrow().as_ref().is_some_and(|(request, _)| request.node == node) {
                load.playing = false;
            } else {
                pending.take();
            }
        }
        if let Some(player) = self.imp().media.borrow_mut().as_mut().filter(|player| player.request.node == node) {
            if player.set_playing(false).is_ok() {
                self.queue_draw();
            }
        }
    }

    pub(crate) fn fail_play(&self, request: &crate::media::Request, name: &'static str, message: String) {
        self.complete_play_if(|pending| pending.same_resource(request), Err((name, message)));
    }

    fn complete_play_if(
        &self, matches: impl FnOnce(&crate::media::Request) -> bool,
        result: Result<(), (&'static str, String)>,
    ) {
        let mut pending = self.imp().pending_play.borrow_mut();
        if pending.as_ref().is_some_and(|(request, _)| matches(request)) {
            let (request, id) = pending.take().expect("matched pending play");
            self.imp().media_results.borrow_mut().push(crate::media::MediaResult::Play(crate::media::PlayResult {
                node: request.node, id, result,
            }));
        }
    }

    fn cancel_seek_if(&self, matches: impl FnOnce(&crate::media::Request) -> bool) {
        let mut pending = self.imp().pending_seek.borrow_mut();
        if pending.as_ref().is_some_and(|(request, _)| matches(request)) {
            let (request, seek) = pending.take().expect("matched pending seek");
            self.imp().media_results.borrow_mut().push(crate::media::MediaResult::SeekFailed {
                node: request.node, id: seek.id,
            });
        }
    }

    pub(crate) fn fail_media(&self, request: &crate::media::Request, name: &'static str, message: String) {
        self.fail_play(request, name, message);
        self.cancel_seek_if(|pending| pending.same_resource(request));
    }

    pub(crate) fn take_media_results(&self) -> Vec<crate::media::MediaResult> {
        self.imp().media_results.take()
    }

    fn cancel_load(&self) {
        if let Some(load) = self.imp().media_request.take() {
            self.cancel_seek_if(|pending| pending.same_resource(&load.request));
        }
    }

    pub(crate) fn toggle_media(&self, request: &crate::media::Request) -> Result<Option<bool>, String> {
        let mut media = self.imp().media.borrow_mut();
        if let Some(player) = media.as_mut().filter(|player| player.request.same_resource(request)) {
            self.cancel_load();
            self.complete_play_if(|current| !current.same_resource(request),
                Err(("AbortError", "Playback was superseded".into())));
            player.toggle()?;
            if !player.playing {
                self.fail_play(request, "AbortError", "Playback was paused".into());
            }
            self.queue_draw();
            Ok(Some(player.playing))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn begin_media_request(&self, request: &Arc<crate::media::Request>) -> bool {
        self.begin_request(request, true)
    }

    fn begin_request(&self, request: &Arc<crate::media::Request>, playing: bool) -> bool {
        let mut pending = self.imp().media_request.borrow_mut();
        if let Some(load) = pending.as_mut().filter(|current| current.request.same_resource(request)) {
            load.playing |= playing;
            return false;
        }
        self.complete_play_if(|current| !current.same_resource(request),
            Err(("AbortError", "Playback was superseded".into())));
        self.cancel_seek_if(|current| !current.same_resource(request));
        *pending = Some(crate::media::PendingLoad { request: request.clone(), playing });
        true
    }

    pub(crate) fn take_media_request(&self, request: &Arc<crate::media::Request>) -> Option<crate::media::PendingLoad> {
        let mut pending = self.imp().media_request.borrow_mut();
        if pending.as_ref().is_some_and(|current| Arc::ptr_eq(&current.request, request)) {
            pending.take()
        } else {
            None
        }
    }

    pub(crate) fn start_media(
        &self,
        request: Arc<crate::media::Request>,
        bytes: Vec<u8>,
        bounds: [f64; 4],
        playing: bool,
    ) -> Result<(), String> {
        let seek = self.imp().pending_seek.borrow().as_ref()
            .filter(|(pending, _)| pending.same_resource(&request)).map(|(_, seek)| *seek);
        self.imp().media.take();
        self.imp().media.replace(Some(crate::media::Player::start(request, bytes, bounds, playing, seek)?));
        self.queue_draw();
        Ok(())
    }

    pub(crate) fn sync_media_element(
        &self, current: impl Fn(&crate::media::Request) -> Option<([f64; 4], bool)>,
    ) {
        let mut pending = self.imp().media_request.borrow_mut();
        if let Some(load) = pending.as_ref().filter(|load| current(&load.request).is_none()) {
            self.fail_media(&load.request, "AbortError", "The media source changed".into());
            pending.take();
        }
        let mut media = self.imp().media.borrow_mut();
        if let Some(player) = media.as_mut() {
            if let Some((bounds, controls)) = current(&player.request) {
                player.bounds = bounds;
                player.controls = controls;
            } else {
                self.fail_media(&player.request, "AbortError", "The media source changed".into());
                media.take();
            }
            self.queue_draw();
        }
    }

    pub(crate) fn update_media(&self) -> Result<Option<crate::media::ClockSample>, String> {
        let mut media = self.imp().media.borrow_mut();
        let Some(player) = media.as_mut() else { return Ok(None) };
        match player.update() {
            Ok(true) => self.queue_draw(),
            Ok(false) => (),
            Err(error) => {
                self.fail_media(&player.request, "NotSupportedError", error.clone());
                media.take();
                self.queue_draw();
                return Err(error);
            }
        }
        if let Some(id) = player.take_failed_seek() {
            let mut pending = self.imp().pending_seek.borrow_mut();
            if pending.as_ref().is_some_and(|(request, seek)| seek.id == id && request.same_resource(&player.request)) {
                pending.take();
                self.imp().media_results.borrow_mut().push(crate::media::MediaResult::SeekFailed {
                    node: player.request.node, id,
                });
            }
        }
        let clock = player.clock();
        if let Some(id) = clock.as_ref().and_then(|sample| sample.completed_seek) {
            let mut pending = self.imp().pending_seek.borrow_mut();
            if pending.as_ref().is_some_and(|(request, seek)| seek.id == id && request.same_resource(&player.request)) {
                pending.take();
            }
        }
        if clock.as_ref().is_some_and(|sample| sample.playing || sample.ended) {
            self.complete_play_if(|request| request.same_resource(&player.request), Ok(()));
        }
        Ok(clock)
    }

    pub(crate) fn show_captions(
        &self, request: &Arc<crate::media::Request>, frame: Arc<donnatella_render::webvtt::CaptionFrame>,
    ) {
        let mut media = self.imp().media.borrow_mut();
        if let Some(player) = media.as_mut().filter(|player| Arc::ptr_eq(&player.request, request)) {
            player.set_captions(frame);
            self.queue_draw();
        }
    }

    pub(crate) fn pause_for_cue(&self, request: &Arc<crate::media::Request>) {
        let mut media = self.imp().media.borrow_mut();
        if let Some(player) = media.as_mut().filter(|p| p.playing && Arc::ptr_eq(&p.request, request)) {
            if player.toggle().is_ok() {
                self.queue_draw();
            }
        }
    }
}
