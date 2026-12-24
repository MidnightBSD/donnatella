//! # donnatella-render (phase 3)
//!
//! Paints a laid-out [`donnatella_layout::BoxTree`] with **cairo** and **pango**:
//! backgrounds and borders as cairo rectangles, text as pango layouts
//! (proper shaping + bidi), replaced content as placeholder boxes.
//!
//! Also provides [`PangoMetrics`], the pango-backed implementation of
//! [`donnatella_layout::FontMetrics`] used to lay out text before painting.
//!
//! Headless rendering to PNG is included (`render_to_png`), which doubles as
//! the test harness; `donnatella-browser` will paint into a GTK drawing area
//! instead.
//!
//! ```no_run
//! let doc = donnatella_html::parse("<body><p>hello</p></body>");
//! let metrics = donnatella_render::PangoMetrics::new();
//! let mut tree = donnatella_layout::build_and_layout(&doc, "", 400.0, &metrics);
//! donnatella_render::render_to_png("out.png", 400, tree.root.height as i32 + 8, &tree).unwrap();
//! ```

use cairo::{Context, Format, ImageSurface};
use donnatella_css::{Color, FontSpec};
use donnatella_layout::{BorderStyle, BoxKind, BoxNode, BoxTree, FontMetrics, ResolvedProps};
use pango::prelude::*;
use pango::{FontDescription, SCALE};
use std::collections::HashMap;

pub mod image;
pub mod svg;
pub mod webfont;

pub use image::{collect_background_images, collect_images, decode_image, image_dimensions, paint_background, paint_image, Image};

// ---------------------------------------------------------------- metrics

/// Pango-backed font metrics + text painting context.
///
/// Uses a **fresh** fontmap (not the process-wide default that GTK creates
/// at startup) so webfonts registered with fontconfig via
/// [`webfont::install_webfonts`] *after* process start are visible.
pub struct PangoMetrics {
    // kept alive: the context holds a reference to it, but we keep the
    // binding explicit so the fontmap outlives every layout/context
    #[allow(dead_code)]
    fontmap: pango::FontMap,
    context: pango::Context,
}

impl PangoMetrics {
    pub fn new() -> Self {
        let fontmap = pangocairo::FontMap::new();
        let context = fontmap.create_context();
        PangoMetrics { fontmap, context }
    }

    pub fn context(&self) -> &pango::Context {
        &self.context
    }

    /// Is `family` resolvable by this fontmap? (diagnostics/tests)
    pub fn has_family(&self, family: &str) -> bool {
        let mut d = FontDescription::new();
        d.set_family(family);
        self.context.load_font(&d).is_some()
    }

    fn layout_for(&self, text: &str, font: &FontSpec) -> pango::Layout {
        let layout = pango::Layout::new(&self.context);
        layout.set_font_description(Some(&font_description(font)));
        layout.set_text(text);
        layout
    }

    /// A layout bound to this metrics' fontmap, synced to `cr` for painting.
    pub fn paint_layout(&self, cr: &Context, text: &str, font: &FontSpec) -> pango::Layout {
        let layout = self.layout_for(text, font);
        pangocairo::functions::update_layout(cr, &layout);
        layout
    }
}

impl Default for PangoMetrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Build a pango font description from a donnatella font spec (size in px).
pub fn font_description(font: &FontSpec) -> FontDescription {
    let mut d = FontDescription::new();
    // pango >= 1.44: set_family accepts a comma-separated family list and
    // tries each family in order, so the full `font-family` stack is kept
    d.set_family(&font.family);
    d.set_absolute_size(font.size_px * SCALE as f64);
    d.set_weight(if font.weight >= 600 {
        pango::Weight::Bold
    } else if font.weight <= 300 {
        pango::Weight::Light
    } else {
        pango::Weight::Normal
    });
    d.set_style(if font.italic {
        pango::Style::Italic
    } else {
        pango::Style::Normal
    });
    d
}

impl FontMetrics for PangoMetrics {
    fn text_width(&self, text: &str, font: &FontSpec) -> f64 {
        let layout = self.layout_for(text, font);
        let (w, _) = layout.pixel_size();
        w as f64
    }

    fn natural_line_height(&self, font: &FontSpec) -> f64 {
        let desc = font_description(font);
        if let Some(f) = self.context.load_font(&desc) {
            let m = f.metrics(None);
            return (m.ascent() + m.descent()) as f64 / SCALE as f64;
        }
        font.size_px * 1.2
    }
}

// ---------------------------------------------------------------- painting

fn set_color(cr: &Context, c: Color) {
    cr.set_source_rgba(c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0, c.a);
}

fn border_px(props: &ResolvedProps) -> [f64; 4] {
    let em = props.font.size_px;
    let mut w = [
        props.border_width[0].to_px(em, 16.0, None),
        props.border_width[1].to_px(em, 16.0, None),
        props.border_width[2].to_px(em, 16.0, None),
        props.border_width[3].to_px(em, 16.0, None),
    ];
    // `none`/`hidden` styles paint nothing regardless of width
    for i in 0..4 {
        if matches!(props.border_style[i], BorderStyle::None | BorderStyle::Hidden) {
            w[i] = 0.0;
        }
    }
    w
}

#[allow(dead_code)]
fn padding_px(props: &ResolvedProps, containing: f64) -> [f64; 4] {
    let em = props.font.size_px;
    [
        props.padding[0].to_px(em, 16.0, Some(containing)),
        props.padding[1].to_px(em, 16.0, Some(containing)),
        props.padding[2].to_px(em, 16.0, Some(containing)),
        props.padding[3].to_px(em, 16.0, Some(containing)),
    ]
}

/// Fill the context's current clip with the canvas background: the root
/// element's background if set (propagated to the box-tree root), else white.
fn paint_canvas(cr: &Context, tree: &BoxTree) {
    match tree.root.props.background {
        Some(c) if c.a > 0.0 => set_color(cr, c),
        _ => cr.set_source_rgb(1.0, 1.0, 1.0),
    }
    cr.paint().unwrap();
}

/// Paint the whole tree into a cairo context. Origin is the context origin.
pub fn render_tree(cr: &Context, tree: &BoxTree) {
    render_tree_with(cr, tree, &HashMap::new())
}

/// Paint the tree, drawing decoded images for `<img>` replaced boxes.
/// `images` maps element `NodeId` -> decoded image (see [`collect_images`]).
pub fn render_tree_with(cr: &Context, tree: &BoxTree, images: &HashMap<donnatella_dom::NodeId, Image>) {
    paint_box(cr, &tree.root, tree.root.width, images, None);
}

/// Like [`render_tree_with`], but text is shaped with `metrics`' fontmap
/// (so webfonts installed via [`webfont::install_webfonts`] are used).
pub fn render_tree_with_metrics(
    cr: &Context,
    tree: &BoxTree,
    images: &HashMap<donnatella_dom::NodeId, Image>,
    metrics: &PangoMetrics,
) {
    paint_box(cr, &tree.root, tree.root.width, images, Some(metrics));
}

/// Total paintable height: the root box height plus any overflowing
/// descendants (relevant when `height: 100%` fixes the root box to the
/// viewport height but content is taller).
pub fn content_height(tree: &BoxTree) -> f64 {
    fn max_bottom(b: &BoxNode, acc: &mut f64) {
        *acc = acc.max(b.y + b.height);
        for c in &b.children {
            max_bottom(c, acc);
        }
    }
    let mut acc = tree.root.height;
    max_bottom(&tree.root, &mut acc);
    acc
}

fn paint_box(
    cr: &Context,
    b: &BoxNode,
    _containing: f64,
    images: &HashMap<donnatella_dom::NodeId, Image>,
    metrics: Option<&PangoMetrics>,
) {
    let make_layout = |cr: &Context, text: &str, font: &FontSpec| -> pango::Layout {
        match metrics {
            Some(m) => m.paint_layout(cr, text, font),
            None => {
                let layout = pangocairo::functions::create_layout(cr);
                layout.set_font_description(Some(&font_description(font)));
                layout.set_text(text);
                layout
            }
        }
    };
    match b.kind {
        BoxKind::TextRun => {
            if b.text.is_empty() {
                return;
            }
            let layout = make_layout(cr, &b.text, &b.props.font);
            set_color(cr, b.props.color);
            cr.move_to(b.x, b.y);
            pangocairo::functions::show_layout(cr, &layout);
            return;
        }
        _ => {}
    }
    // background color, then background image on top (all box kinds except
    // text runs, which return early above)
    if let Some(bg) = b.props.background {
        if bg.a > 0.0 {
            set_color(cr, bg);
            cr.rectangle(b.x, b.y, b.width, b.height);
            cr.fill().unwrap();
        }
    }
    if let Some((_, repeat)) = &b.props.background_image {
        if let Some(el) = b.element {
            if let Some(img) = images.get(&el) {
                paint_background(cr, img, b.x, b.y, b.width, b.height, *repeat);
            }
        }
    }
    // border: one rectangle per side, each in its own border-<side>-color,
    // honoring border-style (dashed/dotted via dash patterns, double as two
    // lines; ridge/outset/groove/inset paint as solid — no 3D shading yet)
    let border = border_px(&b.props);
    if border.iter().any(|&w| w > 0.0) {
        // [top, right, bottom, left]
        let rects = [
            (b.x, b.y, b.width, border[0]),
            (b.x + b.width - border[1], b.y, border[1], b.height),
            (b.x, b.y + b.height - border[2], b.width, border[2]),
            (b.x, b.y, border[3], b.height),
        ];
        for i in 0..4 {
            let (x, y, w, h) = rects[i];
            if w <= 0.0 || h <= 0.0 {
                continue;
            }
            set_color(cr, b.props.border_color[i]);
            let style = b.props.border_style[i];
            match style {
                BorderStyle::Dashed => {
                    let d = w.max(h);
                    cr.set_dash(&[d * 3.0, d * 2.0], 0.0);
                }
                BorderStyle::Dotted => {
                    let d = w.max(h).max(1.0);
                    cr.set_dash(&[d, d], 0.0);
                }
                _ => {}
            }
            if style == BorderStyle::Double && (w >= 3.0 || h >= 3.0) {
                // two lines: outer and inner third of the border band
                if i == 0 || i == 2 {
                    let t = h / 3.0;
                    cr.rectangle(x, y, w, t);
                    cr.fill().unwrap();
                    cr.rectangle(x, y + h - t, w, t);
                    cr.fill().unwrap();
                } else {
                    let t = w / 3.0;
                    cr.rectangle(x, y, t, h);
                    cr.fill().unwrap();
                    cr.rectangle(x + w - t, y, t, h);
                    cr.fill().unwrap();
                }
            } else {
                cr.rectangle(x, y, w, h);
                cr.fill().unwrap();
            }
            cr.set_dash(&[], 0.0);
        }
    }
    if b.kind == BoxKind::Replaced {
        if let Some(el) = b.element {
            if let Some(img) = images.get(&el) {
                paint_image(cr, img, b.x, b.y, b.width, b.height);
                return;
            }
        }
        // no image available: render the alt text if present
        if let Some(alt) = &b.alt_text {
            if !alt.is_empty() {
                let layout = make_layout(cr, alt, &b.props.font);
                set_color(cr, b.props.color);
                cr.move_to(b.x, b.y);
                pangocairo::functions::show_layout(cr, &layout);
                return;
            }
        }
        // form controls and broken images: placeholder fill (bg/border
        // already painted above if styled)
        if b.props.background.map(|c| c.a > 0.0).unwrap_or(false) {
            return; // styled background already painted
        }
        cr.rectangle(b.x, b.y, b.width, b.height);
        cr.set_source_rgb(0.85, 0.85, 0.85);
        cr.fill().unwrap();
        return;
    }
    for c in &b.children {
        paint_box(cr, c, b.width, images, metrics);
    }
}

/// Render a laid-out tree to a PNG file (headless). `height` should be at
/// least `tree.root.height`.
pub fn render_to_png<P: AsRef<std::path::Path>>(
    path: P,
    width: i32,
    height: i32,
    tree: &BoxTree,
) -> std::io::Result<()> {
    render_to_png_with(path, width, height, tree, &HashMap::new())
}

/// Like [`render_to_png`] but paints decoded images for `<img>` boxes.
pub fn render_to_png_with<P: AsRef<std::path::Path>>(
    path: P,
    width: i32,
    height: i32,
    tree: &BoxTree,
    images: &HashMap<donnatella_dom::NodeId, Image>,
) -> std::io::Result<()> {
    let surface = ImageSurface::create(Format::ARgb32, width, height)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
    let cr = Context::new(&surface).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
    paint_canvas(&cr, tree);
    render_tree_with(&cr, tree, images);
    let mut file = std::fs::File::create(&path)?;
    cairo::Surface::write_to_png(&surface, &mut file)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))
}

/// Render a laid-out tree to an in-memory ARGB32 surface (for GUI front
/// ends; `height` should be at least `tree.root.height`).
pub fn render_to_surface(
    width: i32,
    height: i32,
    tree: &BoxTree,
) -> Result<ImageSurface, cairo::Error> {
    render_to_surface_with(width, height, tree, &HashMap::new())
}

/// Like [`render_to_surface`] but paints decoded images for `<img>` boxes.
pub fn render_to_surface_with(
    width: i32,
    height: i32,
    tree: &BoxTree,
    images: &HashMap<donnatella_dom::NodeId, Image>,
) -> Result<ImageSurface, cairo::Error> {
    let surface = ImageSurface::create(Format::ARgb32, width, height)?;
    let cr = Context::new(&surface)?;
    paint_canvas(&cr, tree);
    render_tree_with(&cr, tree, images);
    Ok(surface)
}

/// Like [`render_to_surface_with`] but shapes text with `metrics`' fontmap
/// (webfonts). Also see [`render_to_png_with_metrics`].
pub fn render_to_surface_with_metrics(
    width: i32,
    height: i32,
    tree: &BoxTree,
    images: &HashMap<donnatella_dom::NodeId, Image>,
    metrics: &PangoMetrics,
) -> Result<ImageSurface, cairo::Error> {
    let surface = ImageSurface::create(Format::ARgb32, width, height)?;
    let cr = Context::new(&surface)?;
    paint_canvas(&cr, tree);
    render_tree_with_metrics(&cr, tree, images, metrics);
    Ok(surface)
}

/// Like [`render_to_png_with`] but shapes text with `metrics`' fontmap.
pub fn render_to_png_with_metrics<P: AsRef<std::path::Path>>(
    path: P,
    width: i32,
    height: i32,
    tree: &BoxTree,
    images: &HashMap<donnatella_dom::NodeId, Image>,
    metrics: &PangoMetrics,
) -> std::io::Result<()> {
    let surface = ImageSurface::create(Format::ARgb32, width, height)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
    let cr = Context::new(&surface).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
    paint_canvas(&cr, tree);
    render_tree_with_metrics(&cr, tree, images, metrics);
    let mut file = std::fs::File::create(&path)?;
    cairo::Surface::write_to_png(&surface, &mut file)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))
}

/// Convenience: style + layout a document with pango metrics.
pub fn layout_with_pango(
    doc: &donnatella_dom::Document,
    css: &str,
    width: f64,
    metrics: &PangoMetrics,
) -> BoxTree {
    layout_with_pango_and_images(doc, css, width, metrics, &HashMap::new())
}

/// Like [`layout_with_pango`] but gives `<img>` elements their intrinsic
/// (natural) size from `natural`, a map of element `NodeId` -> (w, h) px.
pub fn layout_with_pango_and_images(
    doc: &donnatella_dom::Document,
    css: &str,
    width: f64,
    metrics: &PangoMetrics,
    natural: &HashMap<donnatella_dom::NodeId, (u32, u32)>,
) -> BoxTree {
    layout_with_pango_and_images_vh(doc, css, width, None, metrics, natural)
}

/// Like [`layout_with_pango_and_images`] but `viewport_height` (when `Some`)
/// is used to resolve percentage heights (`height: 100%`).
pub fn layout_with_pango_and_images_vh(
    doc: &donnatella_dom::Document,
    css: &str,
    width: f64,
    viewport_height: Option<f64>,
    metrics: &PangoMetrics,
    natural: &HashMap<donnatella_dom::NodeId, (u32, u32)>,
) -> BoxTree {
    donnatella_layout::build_and_layout_with_images_vh(doc, css, width, viewport_height, metrics, natural)
}
