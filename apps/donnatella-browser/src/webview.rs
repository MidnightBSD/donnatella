//! The donnatella web view: a custom GTK4 widget that owns the page pipeline
//! (fetch -> parse -> CSS -> JS -> layout -> cairo/pango render) and paints
//! the resulting surface.

use crate::embedded_gauge_accessibility::{GaugeDocument, GaugeDocumentWidget, reconcile_documents};
use crate::gauge_accessibility::{Gauge, GaugeWidget, reconcile_gauges};
use crate::table_accessibility::{Table, TableWidget};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use donnatella_js::{MousePosition, PointerClick};
use gtk4::{gdk, glib};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;

/// One loaded page's state (kept on the UI side after the worker finishes).
pub struct PageState {
    /// The thread running this page's scripts, once it has been painted.
    pub(crate) live: Option<crate::LivePage>,
    pub url: String,
    pub title: String,
    pub(crate) history: crate::tab_history::TabHistory,
    pub(crate) visited_partition: Option<crate::visited_links::Partition>,
    pub(crate) loading_document: bool,
    pub(crate) download_pending: bool,
    pub(crate) pending_navigation_scroll: Option<crate::NavigationScroll>,
    pub(crate) navigation_scroll_revision: u64,
    pub(crate) navigation_scroll_waiting: bool,
    pub(crate) viewport: glib::WeakRef<gtk4::ScrolledWindow>,
    pub html: String,
    pub character_encoding: &'static str,
    pub content_type: String,
    pub(crate) refresh_header: Option<String>,
    pub(crate) default_style: Option<String>,
    pub(crate) policy: donnatella_dom::Policy,
    /// A sandbox inherited when this auxiliary browsing context was created.
    pub(crate) auxiliary_sandbox: Option<donnatella_dom::Sandbox>,
    pub(crate) referrer_policy: Option<String>,
    pub(crate) image_preloads: donnatella_render::ResponseImagePreloads,
    pub(crate) style_sets: crate::page_styles::StyleSets,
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
    /// Raw external script responses keyed by their resolved URL.
    pub js_cache: std::sync::Arc<std::sync::Mutex<Vec<(String, donnatella_js::ScriptResource)>>>,
    /// Decoded images (resolved URL -> image, None = failed), cached.
    pub img_cache: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<(String, donnatella_render::ImageRequestOptions), Option<donnatella_render::DecodedImageResource>>>>,
    pub resize_scheduled: Cell<bool>,
    pub(crate) lazy_images: crate::lazy_images::LazyImages,
    pub(crate) lazy_iframes: crate::lazy_images::LazyLoads<u64>,
    pub(crate) restore_element_scroll: Option<std::sync::Arc<crate::history_regions::ScrollRegions>>,
    pub(crate) element_scroll: std::collections::HashMap<donnatella_dom::NodeId, [f64; 2]>,
    pub(crate) element_scroll_updates: std::collections::HashMap<donnatella_dom::NodeId, [f64; 2]>,
    pub(crate) scrollports: std::collections::HashMap<donnatella_dom::NodeId, donnatella_layout::Scrollport>,
    /// Monotonic render generation; stale worker results are dropped.
    pub render_seq: Cell<u64>,
    /// When the newest render was asked for.
    pub render_asked: Cell<std::time::Instant>,
    /// Render again once that one is shown (`repaint_page`).
    pub repaint_waiting: Cell<bool>,
    /// (version, post-script DOM snapshot) shared with the devtools DOM
    /// inspector. Filled by the render worker after JS runs.
    pub dom: std::sync::Arc<std::sync::Mutex<(u64, Option<donnatella_dom::Document>)>>,
    /// Laid-out box tree of the last render, shared for hit testing
    /// (link clicks, devtools hover). Filled by the render worker.
    pub tree: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<donnatella_layout::BoxTree>>>>,
    pub(crate) frames: std::sync::Arc<std::sync::Mutex<crate::frames::FrameState>>,
    pub(crate) frame_focus: Option<crate::frames::Focus>,
    pub(crate) nested_focus: Option<crate::child_events::NestedFocus>,
    pub(crate) forms: crate::form_state::FormState,
    pub(crate) keyboard_tip: Option<gtk4::Popover>,
    pub(crate) datalist: Option<crate::form_widgets::DatalistPopup>,
    /// Sequence of the most recently requested navigation.
    pub(crate) navigation_seq: u64,
    /// Child browsing contexts created by ordinary `<iframe>` elements.
    pub(crate) iframe_frames: std::sync::Arc<std::sync::Mutex<crate::frames::FrameState>>,
    pub(crate) scrollbar_drag: Option<crate::frame_scroll::ScrollbarDrag>,
    pub(crate) divider_drag: Option<crate::FrameDividerCapture>,
    pub(crate) range_pointer: Option<crate::RangePointer>,
    pub(crate) link_press: Option<crate::LinkPress>,
    pub(crate) pointer_sequence: u64,
    pub(crate) motion_sequence: u64,
    pub(crate) mouse_child: Option<crate::child_events::NestedTarget>,
    pub(crate) dialog_pointer_down: Option<crate::dialog_input::PointerDown>,
    pub(crate) popover_pointer_down: Option<crate::dialog_input::PopoverPointerDown>,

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
    pub(crate) media: RefCell<crate::media::MediaView>,
    table_models: RefCell<Vec<Table>>,
    table_widgets: RefCell<Vec<TableWidget>>,
    gauge_widgets: RefCell<Vec<GaugeWidget>>,
    embedded_gauge_widgets: RefCell<Vec<GaugeDocumentWidget>>,
    /// Find in page: the areas of every match but the current one, then of
    /// the current one, in page coordinates.
    find_marks: RefCell<[Vec<[f64; 4]>; 2]>,
    pub content_height: Cell<i32>,
    /// natural content width (may exceed the visible viewport → horizontal
    /// scrollbar)
    pub content_width: Cell<i32>,
    pub page: RefCell<Option<Rc<RefCell<PageState>>>>,
    pub url: Cell<String>,
    /// Click handler (widget coordinates), set by the app for link/form nav.
    pub click_handler: RefCell<Option<Box<dyn Fn(f64, f64, PointerClick)>>>,
    /// Pointer-release handler in widget coordinates.
    pub release_handler: RefCell<Option<Box<dyn Fn(f64, f64)>>>,
    /// Pointer-motion handler (widget coordinates), set for hover previews.
    pub motion_handler: RefCell<Option<Box<dyn Fn(Option<[f64; 2]>, MousePosition)>>>,
}

impl Default for WebViewImp {
    fn default() -> Self {
        Self {
            texture: RefCell::new(None),
            blink: RefCell::new(None),
            #[cfg(feature = "media")]
            media: RefCell::default(),
            table_models: RefCell::default(),
            table_widgets: RefCell::default(),
            gauge_widgets: RefCell::default(),
            embedded_gauge_widgets: RefCell::default(),
            find_marks: RefCell::default(),
            content_height: Cell::new(0),
            content_width: Cell::new(0),
            page: RefCell::new(None),
            url: Cell::new(String::new()),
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
            for gauge in self.gauge_widgets.take() {
                gauge.widget.unparent();
            }
            for document in self.embedded_gauge_widgets.take() {
                document.unparent();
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
            self.parent_size_allocate(width, height, baseline);
            for table in self.table_widgets.borrow().iter() {
                table.allocate();
            }
            for gauge in self.gauge_widgets.borrow().iter() {
                gauge.allocate([0.0; 2]);
            }
            for document in self.embedded_gauge_widgets.borrow().iter() {
                document.allocate([0.0; 2]);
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
            self.media.borrow().snapshot(snapshot, &*obj);
            let marks = self.find_marks.borrow();
            for (areas, fill, edge) in [
                (&marks[0], gtk4::gdk::RGBA::new(1.0, 0.9, 0.0, 0.4), None),
                (&marks[1], gtk4::gdk::RGBA::new(1.0, 0.55, 0.0, 0.45), Some(gtk4::gdk::RGBA::new(0.85, 0.35, 0.0, 1.0))),
            ] {
                for &[x, y, width, height] in areas {
                    let area = gtk4::graphene::Rect::new(x as f32, y as f32, width as f32, height as f32);
                    snapshot.append_color(&fill, &area);
                    if let Some(edge) = edge {
                        let outline = gtk4::gsk::RoundedRect::from_rect(area, 0.0);
                        snapshot.append_border(&outline, &[1.0; 4], &[edge; 4]);
                    }
                }
            }
            drop(marks);
            if obj.has_focus() {
                let focus = obj.page().and_then(|page| crate::focused_frame_outline(&page));
                if let Some((bounds, outline)) = focus {
                    let rect = |[x, y, width, height]: [f64; 4]| {
                        gtk4::graphene::Rect::new(x as f32, y as f32, width as f32, height as f32)
                    };
                    let color = gtk4::gdk::RGBA::new(0.15, 0.45, 1.0, 1.0);
                    snapshot.push_clip(&rect(bounds));
                    match outline {
                        crate::FrameFocusOutline::Rectangles(rects) => {
                            for bounds in rects {
                                let outline = gtk4::gsk::RoundedRect::from_rect(rect(bounds), 0.0);
                                snapshot.append_border(&outline, &[2.0; 4], &[color; 4]);
                            }
                        }
                        crate::FrameFocusOutline::MapArea(outline) => {
                            let cr = snapshot.append_cairo(&rect(bounds));
                            let _ = outline.paint(&cr);
                        }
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
            click.connect_pressed(move |gesture, detail, x, y| {
                if let Some(w) = weak.upgrade() {
                    w.grab_focus();
                    if let Some(h) = &*w.imp().click_handler.borrow() {
                        let (pointer_type, pointer_id) = match gesture.current_event_device().map(|device| device.source()) {
                            Some(gdk::InputSource::Pen) => ("pen", 2),
                            Some(gdk::InputSource::Touchscreen) => ("touch", 3),
                            _ => ("mouse", 1),
                        };
                        let state = gesture.current_event_state();
                        h(x, y, PointerClick {
                            pointer_type, pointer_id, detail, client: [0; 2],
                            shift: state.contains(gdk::ModifierType::SHIFT_MASK),
                            control: state.contains(gdk::ModifierType::CONTROL_MASK),
                            alt: state.contains(gdk::ModifierType::ALT_MASK),
                            meta: state.intersects(gdk::ModifierType::META_MASK | gdk::ModifierType::SUPER_MASK),
                        });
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
            let weak = obj.downgrade();
            click.connect_cancel(move |_, _| {
                if let Some(w) = weak.upgrade() {
                    #[cfg(feature = "media")]
                    w.clear_media_control();
                    if let Some(page) = w.page() {
                        crate::clear_active_pointer(&page, &w, None);
                    }
                }
            });
            obj.add_controller(click.clone());
            // Unlike widget hover motion, the grab keeps reporting points
            // outside the scroll viewport until the captured button is up.
            let drag = gtk4::GestureDrag::new();
            let weak = obj.downgrade();
            drag.connect_drag_update(move |gesture, dx, dy| {
                if let Some((widget, (x, y))) = weak.upgrade().zip(gesture.start_point()) {
                    if let Some(page) = widget.page() {
                        let point = [x + dx, y + dy];
                        if !crate::drag_frame_divider(&page, &widget, point) {
                            crate::track_selection_viewport_point(&page, point);
                        }
                    }
                }
            });
            obj.add_controller(drag.clone());
            click.group_with(&drag);
        }
        #[cfg(feature = "media")]
        {
            let weak = obj.downgrade();
            let focus = gtk4::EventControllerFocus::new();
            focus.connect_leave(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.clear_media_control();
                }
            });
            obj.add_controller(focus);
        }
        {
            let weak = obj.downgrade();
            let motion = gtk4::EventControllerMotion::new();
            motion.connect_motion(move |controller, x, y| {
                if let Some(w) = weak.upgrade() {
                    if let Some(handler) = &*w.imp().motion_handler.borrow() {
                        use gdk::ModifierType as Mod;
                        let state = controller.current_event_state();
                        let buttons = [
                            Mod::BUTTON1_MASK, Mod::BUTTON3_MASK, Mod::BUTTON2_MASK,
                            Mod::BUTTON4_MASK, Mod::BUTTON5_MASK,
                        ].into_iter().enumerate().fold(0, |bits, (index, mask)| {
                            bits | (u16::from(state.contains(mask)) << index)
                        });
                        handler(Some([x, y]), MousePosition {
                            client: [0; 2], buttons,
                            shift: state.contains(Mod::SHIFT_MASK),
                            control: state.contains(Mod::CONTROL_MASK),
                            alt: state.contains(Mod::ALT_MASK),
                            meta: state.intersects(Mod::META_MASK | Mod::SUPER_MASK),
                        });
                    }
                }
            });
            let weak = obj.downgrade();
            motion.connect_leave(move |_| {
                if let Some(w) = weak.upgrade() {
                    if let Some(handler) = &*w.imp().motion_handler.borrow() {
                        handler(None, MousePosition::default());
                    }
                }
            });
            obj.add_controller(motion);
        }
        obj
    }

    /// Called when the user clicks at widget coordinates `(x, y)`.
    pub fn set_click_handler(&self, f: Box<dyn Fn(f64, f64, PointerClick)>) {
        *self.imp().click_handler.borrow_mut() = Some(f);
    }

    pub fn set_release_handler(&self, f: Box<dyn Fn(f64, f64)>) {
        *self.imp().release_handler.borrow_mut() = Some(f);
    }

    /// Called when the pointer moves in widget coordinates or leaves the widget.
    pub fn set_motion_handler(&self, f: Box<dyn Fn(Option<[f64; 2]>, MousePosition)>) {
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

    pub(crate) fn set_accessible_gauges(&self, gauges: Vec<Gauge>) {
        if reconcile_gauges(self, &mut self.imp().gauge_widgets.borrow_mut(), gauges) {
            self.queue_allocate();
        }
    }

    pub(crate) fn set_accessible_gauge_documents(&self, documents: Vec<GaugeDocument>) {
        if reconcile_documents(self, &mut self.imp().embedded_gauge_widgets.borrow_mut(), documents) {
            self.queue_allocate();
        }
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
        let changed_height = self.imp().content_height.replace(height) != height;
        let changed_width = self.imp().content_width.replace(width) != width;
        if changed_height || changed_width {
            self.set_size_request(width, height);
            self.queue_resize();
        }
        self.queue_draw();
    }

    /// Mark the places found by find in page: `others` and the `current` match.
    pub(crate) fn set_find_marks(&self, others: Vec<[f64; 4]>, current: Vec<[f64; 4]>) {
        let marks = [others, current];
        if *self.imp().find_marks.borrow() != marks {
            self.imp().find_marks.replace(marks);
            self.queue_draw();
        }
    }

    /// The picture of the page on show, for printing.
    pub(crate) fn texture(&self) -> Option<gtk4::gdk::Texture> {
        self.imp().texture.borrow().clone()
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
