//! The first look at a page, painted before its scripts have run.
//!
//! A full render needs every script, image and font, which on a large site
//! takes many seconds. The first early paint needs only the markup and the
//! stylesheets. While the page thread is busy with scripts, a [`Painter`]
//! repaints on a thread of its own as images arrive.
//!
//! These are pictures: the document and hit-testing slots stay empty until
//! the full render replaces them, because scripts may still move or replace
//! anything a click would refer to.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use donnatella_dom::{Document, NodeId};
use donnatella_layout::PageStyles;
use donnatella_render::{Image, ImageViewport, PangoMetrics, SelectedImage};

use crate::frame_scroll;

/// Collect images for this long before painting them.
const GATHER: Duration = Duration::from_millis(100);

pub(crate) struct EarlyPaint {
    pub(crate) pixels: Vec<u8>,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) title: String,
    /// Not a repaint with more images.
    pub(crate) first: bool,
    /// Images with `loading=lazy` that are on the screen or just below it.
    pub(crate) visible_lazy_images: HashMap<NodeId, String>,
}

/// Whether anything other than stylesheets can hold up the full render.
pub(crate) fn is_useful(doc: &Document) -> bool {
    ["script", "img", "iframe", "object", "embed"].iter()
        .any(|tag| !doc.get_elements_by_tag_name(tag).is_empty())
}

/// A page as its markup and stylesheets describe it.
pub(crate) struct Snapshot {
    doc: Document,
    styles: Arc<PageStyles>,
    viewport: ImageViewport,
    sources: HashMap<NodeId, SelectedImage>,
}

/// What has been loaded so far, by URL. Failures are recorded as `None`.
#[derive(Default)]
pub(crate) struct Loaded {
    images: HashMap<(String, donnatella_render::ImageRequestOptions), Option<Image>>,
    /// Still encoded, as CSS images are looked up.
    backgrounds: HashMap<String, Vec<u8>>,
}

/// Substitute the authored standby text in a layout-only document copy.
pub(crate) fn replace_object_fallback(doc: &mut Document, node: NodeId) -> Option<NodeId> {
    let text = doc.legacy_object_standby(node)?.to_owned();
    doc.remove_children(node);
    let text = doc.create_text(&text);
    doc.append_child(node, text);
    Some(text)
}

impl Snapshot {
    pub(crate) fn new(
        doc: &Document,
        viewport: ImageViewport,
        metrics: &PangoMetrics,
        load_stylesheet: &dyn Fn(&str, Option<donnatella_net::CorsMode>) -> Option<donnatella_render::StylesheetResource>,
    ) -> Snapshot {
        let mut doc = doc.clone();
        donnatella_render::hydrate_lazy_pictures(&mut doc);
        let css = donnatella_render::collect_author_css_with_request(&doc, viewport, load_stylesheet);
        let styles = donnatella_layout::style_page_for_layout(&doc, &css, viewport.width, viewport.height, metrics);
        let sources = donnatella_render::select_image_sources(&doc, viewport);
        Snapshot { doc, styles: Arc::new(styles), viewport, sources }
    }

    /// Replace fallback content only in the picture shown during an object fetch.
    pub(crate) fn object_standby(
        doc: &Document, styles: &Arc<PageStyles>, viewport: ImageViewport, node: NodeId,
    ) -> Option<Self> {
        doc.legacy_object_standby(node)?;
        let mut doc = doc.clone();
        replace_object_fallback(&mut doc, node)?;
        let sources = donnatella_render::select_image_sources(&doc, viewport);
        Some(Self { doc, styles: Arc::clone(styles), viewport, sources })
    }

    /// The CSS background images that the page uses.
    pub(crate) fn background_urls(&self) -> Vec<String> {
        let urls = RefCell::new(Vec::new());
        donnatella_render::collect_styled_background_images(&self.doc, &self.styles.elements, &|url| {
            urls.borrow_mut().push(url.to_owned());
            None
        });
        urls.into_inner()
    }

    /// Paint without webfonts, embedded documents and list markers. Images
    /// that are not `loaded` take the space their attributes and styles give
    /// them.
    pub(crate) fn paint(&self, metrics: &PangoMetrics, loaded: &Loaded) -> Option<EarlyPaint> {
        let (doc, viewport) = (&self.doc, self.viewport);
        let mut images = donnatella_render::load_selected_image_requests(&self.sources, &|source| loaded.images.get(&(source.url.clone(), source.options))?.clone());
        let mut sizes = donnatella_render::image_intrinsic_sizes(&images, &self.sources);
        let mut unavailable = donnatella_render::image::unavailable_images(doc, &images);
        for (&node, source) in &self.sources {
            if !loaded.images.contains_key(&(source.url.clone(), source.options)) {
                sizes.insert(node, (0, 0));
                unavailable.remove(&node);
            }
        }
        for (node, image) in donnatella_render::collect_styled_background_images(
            doc, &self.styles.elements, &|url| loaded.backgrounds.get(url).cloned(),
        ) {
            images.entry(node).or_insert(image);
        }
        let (tree, markers) = donnatella_render::layout_styled_page(
            doc, &self.styles, viewport.width, viewport.height, metrics,
            &sizes, &unavailable, &HashSet::new(), &HashSet::new(), &|_| None,
        );
        let visible_lazy_images = self.visible_lazy_images(&tree.root);
        let height = (donnatella_render::content_height(&tree).ceil() as i32).clamp(8, 16384);
        let width = (donnatella_render::content_width(&tree).ceil() as i32).max(viewport.width as i32).min(16384);
        let scene = frame_scroll::Scene {
            width,
            height,
            dividers: Vec::new(),
            page: Some(frame_scroll::PagePaint {
                marquee_offsets: Default::default(),
                tree: Arc::new(tree),
                blink: None,
                images,
                markers,
                posters: HashMap::new(),
                text_ink: HashMap::new(),
                focus: Vec::new(),
                blink_focus: Vec::new(),
            }),
        };
        let (surface, _) = scene.render(&[], metrics).ok()?;
        let width = surface.width();
        Some(EarlyPaint {
            pixels: crate::packed_pixels(surface), width, height,
            title: doc.document_title(), first: loaded.images.is_empty() && loaded.backgrounds.is_empty(),
            visible_lazy_images,
        })
    }

    /// Those that need no scrolling, or at most one screen of it. They would
    /// otherwise wait until every script has run.
    pub(crate) fn image_options(&self, node: NodeId) -> donnatella_render::ImageRequestOptions {
        self.sources.get(&node).map_or_else(Default::default, |source| source.options)
    }

    fn visible_lazy_images(&self, root: &donnatella_layout::BoxNode) -> HashMap<NodeId, String> {
        let mut found = HashMap::new();
        let Some(height) = self.viewport.height else { return found };
        let mut boxes = vec![root];
        while let Some(node) = boxes.pop() {
            boxes.extend(&node.children);
            let Some(element) = node.element.filter(|_| node.y < 2.0 * height && node.y + node.height >= 0.0) else { continue };
            if let Some(source) = self.sources.get(&element).filter(|_| {
                self.doc.get_attribute(element, "loading").is_some_and(|value| value.eq_ignore_ascii_case("lazy"))
            }) {
                found.insert(element, source.url.clone());
            }
        }
        found
    }
}

enum Message {
    Image(String, donnatella_render::ImageRequestOptions, Option<Image>),
    Background(String, Vec<u8>),
    Start(Box<Snapshot>),
    ObjectStandby(Box<Snapshot>),
    ObjectFinished,
    Stop,
}

/// Repaints a [`Snapshot`] on another thread as its images arrive.
pub(crate) struct Painter {
    sender: Sender<Message>,
    /// Held while painting; true once nothing more may be shown.
    stopped: Arc<Mutex<bool>>,
}

/// Tells a [`Painter`] about images; usable from any thread.
#[derive(Clone)]
pub(crate) struct ImageReports(Sender<Message>);

impl ImageReports {
    pub(crate) fn report(&self, url: &str, options: donnatella_render::ImageRequestOptions, image: Option<Image>) {
        let _ = self.0.send(Message::Image(url.to_owned(), options, image));
    }
    /// Report a separately loaded CSS background response.
    pub(crate) fn report_response(&self, url: &str, response: &donnatella_net::FetchResponse) {
        if (200..300).contains(&response.status)
            && response.header("content-type").is_some_and(|kind| kind.starts_with("image/"))
        {
            let _ = self.0.send(Message::Background(url.to_owned(), response.body.clone()));
        }
    }

}

impl Painter {
    /// `show` receives each paint, never after [`Painter::stop`] returns.
    pub(crate) fn new(show: impl Fn(EarlyPaint) + Send + 'static) -> (Painter, ImageReports) {
        let (sender, receiver) = channel();
        let stopped = Arc::new(Mutex::new(false));
        let reports = ImageReports(sender.clone());
        let painter = Painter { sender, stopped: stopped.clone() };
        crate::spawn_worker(move || {
            let mut loaded = Loaded::default();
            let mut snapshot = None;
            let mut standby = None;
            let mut metrics = None;
            // When to paint what has arrived since the last paint.
            let mut due: Option<Instant> = None;
            loop {
                let message = match due.filter(|_| standby.is_some() || snapshot.is_some()) {
                    Some(due) => receiver.recv_timeout(due.saturating_duration_since(Instant::now())),
                    None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match message {
                    Ok(Message::Image(url, options, image)) => {
                        loaded.images.insert((url, options), image);
                        due.get_or_insert_with(|| Instant::now() + GATHER);
                    }
                    Ok(Message::Background(url, bytes)) => {
                        loaded.backgrounds.insert(url, bytes);
                        due.get_or_insert_with(|| Instant::now() + GATHER);
                    }
                    Ok(Message::Start(page)) => snapshot = Some(page),
                    Ok(Message::ObjectStandby(page)) => {
                        standby = Some(page);
                        due.get_or_insert_with(|| Instant::now() + GATHER);
                    }
                    Ok(Message::ObjectFinished) => standby = None,
                    Err(RecvTimeoutError::Timeout) => {
                        due = None;
                        let Some(page) = standby.as_ref().or(snapshot.as_ref()) else { continue };
                        let stopped = stopped.lock().unwrap();
                        if *stopped {
                            return;
                        }
                        let metrics = metrics.get_or_insert_with(PangoMetrics::new);
                        if let Some(mut paint) = page.paint(metrics, &loaded) {
                            paint.first = false;
                            show(paint);
                        }
                    }
                    Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        (painter, reports)
    }

    pub(crate) fn start(&self, snapshot: Snapshot) {
        let _ = self.sender.send(Message::Start(Box::new(snapshot)));
    }

    pub(crate) fn show_object_standby(&self, snapshot: Snapshot) {
        let _ = self.sender.send(Message::ObjectStandby(Box::new(snapshot)));
    }

    pub(crate) fn finish_object_standby(&self) {
        let _ = self.sender.send(Message::ObjectFinished);
    }

    /// Show nothing more, waiting for a paint that is under way. This also
    /// keeps it from using fontconfig while webfonts are being installed.
    pub(crate) fn stop(&self) {
        if let Ok(mut stopped) = self.stopped.lock() {
            *stopped = true;
        }
        let _ = self.sender.send(Message::Stop);
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT: ImageViewport = ImageViewport { width: 200.0, height: Some(100.0), device_pixel_ratio: 1.0 };

    fn pixel(paint: &EarlyPaint, x: i32, y: i32) -> &[u8] {
        let at = ((y * paint.width + x) * 4) as usize;
        &paint.pixels[at..at + 4]
    }

    #[test]
    fn shows_styled_content_and_leaves_room_for_images() {
        let doc = donnatella_html::parse_document(
            "<title>T</title><link rel=stylesheet href=http://example.test/a.css>\
             <img src=http://example.test/a.png width=20 height=50><p></p>\
             <noscript><div style='height:500px'></div></noscript><script>document.title='x'</script>",
        );
        assert!(is_useful(&doc));
        let snapshot = Snapshot::new(&doc, VIEWPORT, &PangoMetrics::new(), &|url, _| {
            assert_eq!(url, "http://example.test/a.css");
            Some(donnatella_render::StylesheetResource::from_bytes(
                b"body{margin:0} img{display:block} p{margin:0;height:20px;background:#f00}".to_vec(),
                false,
            ))
        });
        let paint = snapshot.paint(&PangoMetrics::new(), &Loaded::default()).unwrap();
        assert_eq!(paint.title, "T");
        assert_eq!(pixel(&paint, 5, 60), [0, 0, 255, 255]);
        assert_ne!(pixel(&paint, 5, 40), [0, 0, 255, 255]);
        assert!(paint.height < 500);
    }

    #[test]
    fn images_are_added_as_they_arrive() {
        let doc = donnatella_html::parse_document("<img src=http://example.test/a.png>");
        let snapshot = Snapshot::new(&doc, VIEWPORT, &PangoMetrics::new(), &|_, _| None);
        let (sender, receiver) = channel();
        let (painter, reports) = Painter::new(move |paint| sender.send(paint).unwrap());
        // It may finish before the page is ready to be painted.
        let green = Image::from_rgba(1, 1, vec![0, 255, 0, 255].repeat(1600));
        reports.report("http://example.test/a.png", Default::default(), Some(Image::from_rgba(40, 40, green.rgba)));
        painter.start(snapshot);
        let paint = receiver.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(!paint.first);
        assert_eq!(pixel(&paint, 20, 20), [0, 255, 0, 255]);
        painter.stop();
        reports.report("http://example.test/b.png", Default::default(), None);
        assert!(receiver.recv_timeout(GATHER * 3).is_err());
    }

    #[test]
    fn css_backgrounds_are_requested_and_painted() {
        let doc = donnatella_html::parse_document("<style>body{margin:0} p{margin:0;height:20px;background:url(http://example.test/b.gif)}</style><p></p>");
        let snapshot = Snapshot::new(&doc, VIEWPORT, &PangoMetrics::new(), &|_, _| None);
        assert_eq!(snapshot.background_urls(), ["http://example.test/b.gif"]);
        // one opaque red pixel
        let gif = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
        let mut loaded = Loaded::default();
        loaded.backgrounds.insert("http://example.test/b.gif".into(), gif.to_vec());
        let paint = snapshot.paint(&PangoMetrics::new(), &loaded).unwrap();
        assert_eq!(pixel(&paint, 5, 5), [0, 0, 255, 255]);
    }

    #[test]
    fn standby_substitutes_text_only_in_legacy_paint_snapshots() {
        let html = "<object data='/resource' standby='Loading &amp; preparing'>Fallback</object>";
        let doc = donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4);
        let node = doc.get_elements_by_tag_name("object")[0];
        let snapshot = Snapshot::new(&doc, VIEWPORT, &PangoMetrics::new(), &|_, _| None);
        let standby = Snapshot::object_standby(&doc, &snapshot.styles, VIEWPORT, node).unwrap();
        assert_eq!(standby.doc.text_content(node), "Loading & preparing");
        assert_eq!(snapshot.doc.text_content(node), "Fallback");
        assert_eq!(doc.text_content(node), "Fallback");
        let modern = donnatella_html::parse_document(html);
        let node = modern.get_elements_by_tag_name("object")[0];
        assert!(Snapshot::object_standby(&modern, &snapshot.styles, VIEWPORT, node).is_none());
    }

    #[test]
    fn lazy_images_on_the_first_screens_are_found() {
        let doc = donnatella_html::parse_document(
            "<style>body{margin:0} img{display:block;width:10px;height:150px}</style>\
             <img loading=lazy src=http://example.test/a.png><img src=http://example.test/b.png>\
             <img loading=LAZY src=http://example.test/c.png>",
        );
        let find = |height| {
            let viewport = ImageViewport { height, ..VIEWPORT };
            let snapshot = Snapshot::new(&doc, viewport, &PangoMetrics::new(), &|_, _| None);
            let paint = snapshot.paint(&PangoMetrics::new(), &Loaded::default()).unwrap();
            let mut urls: Vec<_> = paint.visible_lazy_images.into_values().collect();
            urls.sort();
            urls
        };
        assert_eq!(find(Some(100.0)), ["http://example.test/a.png"]);
        assert_eq!(find(Some(200.0)), ["http://example.test/a.png", "http://example.test/c.png"]);
        assert!(find(None).is_empty());
    }

    #[test]
    fn a_plain_page_is_only_painted_once() {
        assert!(!is_useful(&donnatella_html::parse_document("<p>text</p>")));
    }
}
