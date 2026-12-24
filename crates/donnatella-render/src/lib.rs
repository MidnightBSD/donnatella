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
use donnatella_layout::{BoxKind, BoxNode, BoxTree, FontMetrics, Layout, ResolvedProps};
use pango::prelude::*;
use pango::{FontDescription, SCALE};
use std::collections::HashMap;

pub mod image;
pub mod svg;

pub use image::{collect_background_images, collect_images, decode_image, image_dimensions, paint_background, paint_image, Image};

// ---------------------------------------------------------------- metrics

/// Pango-backed font metrics + text painting context.
pub struct PangoMetrics {
    context: pango::Context,
}

impl PangoMetrics {
    pub fn new() -> Self {
        let fontmap = pangocairo::FontMap::default();
        let context = fontmap.create_context();
        PangoMetrics { context }
    }

    fn layout_for(&self, cr: &Context, text: &str, font: &FontSpec) -> pango::Layout {
        let layout = pangocairo::functions::create_layout(cr);
        layout.set_font_description(Some(&font_description(font)));
        layout.set_text(text);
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
        // measure without a cairo context: use a scratch surface
        let surface = ImageSurface::create(Format::ARgb32, 1, 1).unwrap();
        let cr = Context::new(&surface).unwrap();
        let layout = self.layout_for(&cr, text, font);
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
    [
        props.border_width[0].to_px(em, 16.0, None),
        props.border_width[1].to_px(em, 16.0, None),
        props.border_width[2].to_px(em, 16.0, None),
        props.border_width[3].to_px(em, 16.0, None),
    ]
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
    paint_box(cr, &tree.root, tree.root.width, images);
}

fn paint_box(cr: &Context, b: &BoxNode, _containing: f64, images: &HashMap<donnatella_dom::NodeId, Image>) {
    match b.kind {
        BoxKind::TextRun => {
            if b.text.is_empty() {
                return;
            }
            let layout = pangocairo::functions::create_layout(cr);
            layout.set_font_description(Some(&font_description(&b.props.font)));
            layout.set_text(&b.text);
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
    // border: one rectangle per side, in border-color
    let border = border_px(&b.props);
    if border.iter().any(|&w| w > 0.0) {
        set_color(cr, b.props.border_color);
        // [top, right, bottom, left]
        let rects = [
            (b.x, b.y, b.width, border[0]),
            (b.x + b.width - border[1], b.y, border[1], b.height),
            (b.x, b.y + b.height - border[2], b.width, border[2]),
            (b.x, b.y, border[3], b.height),
        ];
        for (x, y, w, h) in rects {
            if w > 0.0 && h > 0.0 {
                cr.rectangle(x, y, w, h);
                cr.fill().unwrap();
            }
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
                let layout = pangocairo::functions::create_layout(cr);
                layout.set_font_description(Some(&font_description(&b.props.font)));
                layout.set_text(alt);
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
        paint_box(cr, c, b.width, images);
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
    let _ = Layout::new(metrics);
    donnatella_layout::build_and_layout_with_images(doc, css, width, metrics, natural)
}
