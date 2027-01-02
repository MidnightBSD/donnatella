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
use donnatella_layout::Layer;
use donnatella_layout::box_tree::{BackgroundClip, Outline, OutlineOffset, WritingMode};
use donnatella_layout::{
    BorderStyle, BoxKind, BoxNode, BoxTree, FontMetrics, ResolvedProps, Visibility,
};
use pango::prelude::*;
use pango::{FontDescription, SCALE};
use std::cell::RefCell;
use std::collections::HashMap;

mod joined_text;
pub mod webvtt;
mod control_text;
pub use control_text::{ControlTextDrag, TextareaGeometry, control_text_drag_at, control_text_offset_at};
mod gradient;
mod shadow;
pub mod image;
pub mod svg;
mod table_border;
mod response_preload;
mod responsive_image;
mod stylesheet;
pub use stylesheet::{AuthorSheet, author_sheet, author_sheets, author_sheets_before, collect_author_css, collect_author_css_with_request, default_stylesheet_set, fetch_stylesheet_resource, preferred_stylesheet_candidate, resolve_link, stylesheet_candidate, stylesheet_candidates, stylesheet_cors_mode, stylesheet_resource, stylesheet_set_titles, StylesheetResource};
pub use response_preload::ResponseImagePreloads;
pub use responsive_image::{hydrate_lazy_pictures, ImageRequestOptions, ImageSourceSize, ImageViewport, SelectedImage, auto_image_sizes, has_auto_sized_images, image_preload_request, image_preload_url, image_preloads, resolve_document_base, resolve_document_base_before,
    select_image_sources, select_image_requests, select_images_for_layout, select_sized_image_requests, select_video_posters};
pub mod webfont;
pub mod fontdecode;

pub use image::{DecodedImageResource, fetch_decoded_image, fetch_image_request, image_origin_for_document, load_selected_image_requests, collect_background_images, collect_styled_background_images, collect_images, computed_background_image, image_intrinsic_sizes, load_selected_images, decode_favicon, decode_image, fetch_paint_resource, image_dimensions, paint_background, paint_image, Image, MarkerImages};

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
    /// Shaping is by far the most expensive part of layout, and pages keep
    /// asking about the same words. The fontmap never changes, so neither
    /// do the answers.
    measured: RefCell<Vec<(FontSpec, FontCache)>>,
}

/// What has been measured in one font.
#[derive(Default)]
struct FontCache {
    widths: HashMap<WidthKind, HashMap<Box<str>, f64>>,
    baselines: HashMap<Box<str>, f64>,
    line_height: Option<f64>,
    joined_advances: HashMap<JoinedText, Option<Vec<f64>>>,
}

#[derive(PartialEq, Eq, Hash)]
struct JoinedText {
    text: String,
    fragment_lengths: Vec<usize>,
}

/// Letter spacing, word spacing and direction handling of a measured width.
type WidthKind = (u64, u64, Shaping);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Shaping {
    Plain,
    Level(u8),
    Override(bool),
}

/// Longer runs rarely repeat; do not keep them.
const MAX_CACHED_TEXT: usize = 128;
/// Start over beyond this many entries for one font and kind.
const MAX_CACHED_ENTRIES: usize = 50_000;
/// A joined measurement retains fragment boundaries and several advances.
const MAX_CACHED_JOINS: usize = 1_024;

fn cached(entries: &mut HashMap<Box<str>, f64>, text: &str, measure: impl FnOnce() -> f64) -> f64 {
    if text.len() > MAX_CACHED_TEXT {
        return measure();
    }
    if let Some(&value) = entries.get(text) {
        return value;
    }
    if entries.len() >= MAX_CACHED_ENTRIES {
        entries.clear();
    }
    let value = measure();
    entries.insert(text.into(), value);
    value
}

impl PangoMetrics {
    pub fn new() -> Self {
        let fontmap = pangocairo::FontMap::new();
        let context = fontmap.create_context();
        PangoMetrics { fontmap, context, measured: RefCell::default() }
    }

    pub fn context(&self) -> &pango::Context {
        &self.context
    }

    fn with_cache<T>(&self, font: &FontSpec, action: impl FnOnce(&mut FontCache) -> T) -> T {
        let mut fonts = self.measured.borrow_mut();
        let position = fonts.iter().position(|(known, _)| known == font).unwrap_or_else(|| {
            fonts.push((font.clone(), FontCache::default()));
            fonts.len() - 1
        });
        action(&mut fonts[position].1)
    }

    fn cached_width(
        &self, text: &str, font: &FontSpec, letter: f64, word: f64, shaping: Shaping, measure: impl FnOnce() -> f64,
    ) -> f64 {
        self.with_cache(font, |cache| {
            cached(cache.widths.entry((letter.to_bits(), word.to_bits(), shaping)).or_default(), text, measure)
        })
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
    fn joined_text_advances(&self, fragments: &[&str], font: &FontSpec) -> Option<Vec<f64>> {
        let text = fragments.concat();
        if text.len() > MAX_CACHED_TEXT {
            return joined_text::advances(self, &text, fragments, font);
        }
        let key = JoinedText {
            text,
            fragment_lengths: fragments.iter().map(|fragment| fragment.len()).collect(),
        };
        self.with_cache(font, |cache| {
            if let Some(value) = cache.joined_advances.get(&key) {
                return value.clone();
            }
            let value = joined_text::advances(self, &key.text, fragments, font);
            if cache.joined_advances.len() >= MAX_CACHED_JOINS {
                cache.joined_advances.clear();
            }
            cache.joined_advances.insert(key, value.clone());
            value
        })
    }

    #[allow(deprecated)]
    fn text_has_rtl(&self, text: &str) -> bool {
        use pango::BidiType;
        text.chars().any(|ch| !ch.is_ascii()
            && matches!(BidiType::for_unichar(ch), BidiType::R | BidiType::Al | BidiType::An))
    }

    fn bidi_levels(&self, text: &str, base: donnatella_layout::box_tree::Direction) -> Option<Vec<(usize, usize, u8)>> {
        if text.is_empty() || text.len() > i32::MAX as usize { return None; }
        let direction = match base {
            donnatella_layout::box_tree::Direction::Ltr => pango::Direction::Ltr,
            donnatella_layout::box_tree::Direction::Rtl => pango::Direction::Rtl,
        };
        Some(pango::itemize_with_base_dir(&self.context, direction, text, 0, text.len() as i32, &pango::AttrList::new(), None)
            .into_iter().map(|item| (item.offset() as usize, (item.offset() + item.length()) as usize, item.analysis().level())).collect())
    }

    fn character_position(&self, text: &str, index: usize, font: &FontSpec,
        letter: f64, _word: f64, level: Option<u8>, direction: Option<donnatella_layout::box_tree::Direction>, _rtl: bool) -> f64 {
        let wrapped = direction.map(|direction| override_text(text, direction))
            .or_else(|| level.map(|level| bidi_level_text(text, level)));
        let shaped = wrapped.as_deref().unwrap_or(text);
        let layout = self.layout_for(shaped, font);
        if letter != 0.0 {
            if wrapped.is_some() { set_override_letter_spacing(&layout, shaped, letter); }
            else {
                let attrs = pango::AttrList::new();
                attrs.insert(pango::AttrInt::new_letter_spacing((letter * SCALE as f64) as i32));
                layout.set_attributes(Some(&attrs));
            }
        }
        let offset = if wrapped.is_some() { 3 } else { 0 };
        let rect = layout.index_to_pos((index + offset) as i32);
        f64::from(rect.x()) / f64::from(SCALE) - if wrapped.is_some() { letter / 2.0 } else { 0.0 }
    }

    fn text_width_bidi_level(&self, text: &str, font: &FontSpec, letter: f64, word: f64, level: u8) -> f64 {
        self.cached_width(text, font, letter, word, Shaping::Level(level), || {
            let wrapped = bidi_level_text(text, level);
            let layout = self.layout_for(&wrapped, font);
            if letter != 0.0 { set_override_letter_spacing(&layout, &wrapped, letter); }
            (f64::from(layout.pixel_size().0) - if text.is_empty() { 0.0 } else { letter }).max(0.0)
                + word * text.matches(' ').count() as f64
        })
    }

    fn text_width(&self, text: &str, font: &FontSpec) -> f64 {
        self.cached_width(text, font, 0.0, 0.0, Shaping::Plain, || {
            f64::from(self.layout_for(text, font).pixel_size().0)
        })
    }

    fn text_width_spacing(&self, text: &str, font: &FontSpec, letter_spacing: f64, word_spacing: f64) -> f64 {
        if letter_spacing == 0.0 && word_spacing == 0.0 {
            return self.text_width(text, font);
        }
        self.cached_width(text, font, letter_spacing, word_spacing, Shaping::Plain, || {
            let layout = self.layout_for(text, font);
            if letter_spacing != 0.0 {
                let attrs = pango::AttrList::new();
                attrs.insert(pango::AttrInt::new_letter_spacing((letter_spacing * SCALE as f64) as i32));
                layout.set_attributes(Some(&attrs));
            }
            let (w, _) = layout.pixel_size();
            // pango has no word-spacing attribute; add it arithmetically
            w as f64 + word_spacing * text.matches(' ').count() as f64
        })
    }

    fn text_width_override(&self, text: &str, font: &FontSpec, letter: f64, word: f64, direction: Option<donnatella_layout::box_tree::Direction>) -> f64 {
        match direction {
            Some(direction) => {
                let rtl = matches!(direction, donnatella_layout::box_tree::Direction::Rtl);
                self.cached_width(text, font, letter, word, Shaping::Override(rtl), || {
                    let wrapped = override_text(text, direction);
                    let layout = self.layout_for(&wrapped, font);
                    if letter != 0.0 { set_override_letter_spacing(&layout, &wrapped, letter); }
                    // Pango includes one extra letter-spacing advance at the
                    // boundary between the override controls and the run.
                    (f64::from(layout.pixel_size().0) - if text.is_empty() { 0.0 } else { letter }).max(0.0)
                        + word * text.matches(' ').count() as f64
                })
            }
            None => self.text_width_spacing(text, font, letter, word),
        }
    }

    fn text_baseline(&self, text: &str, font: &FontSpec) -> f64 {
        self.with_cache(font, |cache| cached(&mut cache.baselines, text, || {
            self.layout_for(text, font).baseline() as f64 / SCALE as f64
        }))
    }

    fn natural_line_height(&self, font: &FontSpec) -> f64 {
        self.with_cache(font, |cache| *cache.line_height.get_or_insert_with(|| font_line_height(&self.context, font)))
    }
}

fn font_line_height(context: &pango::Context, font: &FontSpec) -> f64 {
    let Some(font_face) = context.load_font(&font_description(font)) else {
        return font.size_px * 1.2;
    };
    let metrics = font_face.metrics(None);
    (metrics.ascent() + metrics.descent()) as f64 / SCALE as f64
}

// Pango itemization has already resolved every character in this run to the
// same level. Force that final direction while shaping, including characters
// whose original bidi class was overridden by an earlier Unicode control.
fn bidi_level_text(text: &str, level: u8) -> String {
    let control = if level % 2 == 0 { '\u{202d}' } else { '\u{202e}' };
    format!("{control}{text}\u{202c}")
}

/// Unicode directional override controls let Pango shape the logical text
/// without reversing codepoints or breaking combining marks.
fn override_text(text: &str, direction: donnatella_layout::box_tree::Direction) -> String {
    let control = match direction {
        donnatella_layout::box_tree::Direction::Ltr => '\u{202d}',
        donnatella_layout::box_tree::Direction::Rtl => '\u{202e}',
    };
    format!("{control}{text}\u{202c}")
}

fn set_override_letter_spacing(layout: &pango::Layout, text: &str, letter: f64) {
    let attrs = pango::AttrList::new();
    let mut attr = pango::AttrInt::new_letter_spacing((letter * f64::from(SCALE)) as i32);
    // The directional controls are three UTF-8 bytes each. They are not
    // characters to which CSS letter-spacing should add advance.
    attr.set_start_index(3);
    attr.set_end_index(text.len().saturating_sub(3) as u32);
    attrs.insert(attr);
    layout.set_attributes(Some(&attrs));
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
        Some(c) if c.a > 0.0 && filtered_canvas_color(tree).is_none() => set_color(cr, c),
        _ => cr.set_source_rgb(1.0, 1.0, 1.0),
    }
    cr.paint().unwrap();
}

/// Decoded images used for painting. Marker images are separate from
/// replaced elements and backgrounds, which can share their originating node.
pub struct ImageResources<'a> {
    pub elements: &'a HashMap<donnatella_dom::NodeId, Image>,
    pub markers: &'a MarkerImages,
    pub posters: &'a HashMap<donnatella_dom::NodeId, Image>,
    /// A foreground-only overlay selected by browser history. Layout and
    /// resource selection always use the normal styles in the box tree.
    pub text_ink: Option<&'a HashMap<donnatella_dom::NodeId, Color>>,
    /// Position of the native indeterminate progress pulse, from zero to one.
    pub progress_position: Option<f64>,
}

/// Paint the whole tree into a cairo context. Origin is the context origin.
pub fn render_tree(cr: &Context, tree: &BoxTree) {
    render_tree_with(cr, tree, &HashMap::new())
}

/// Paint the tree, drawing decoded images for `<img>` replaced boxes.
/// `images` maps element `NodeId` -> decoded image (see [`collect_images`]).
pub fn render_tree_with(cr: &Context, tree: &BoxTree, images: &HashMap<donnatella_dom::NodeId, Image>) {
    let resources = ImageResources { elements: images, markers: &HashMap::new(), posters: &HashMap::new(), text_ink: None, progress_position: None };
    paint_root(cr, tree, &resources, None);
}

/// Like [`render_tree_with`], but text is shaped with `metrics`' fontmap
/// (so webfonts installed via [`webfont::install_webfonts`] are used).
pub fn render_tree_with_metrics(
    cr: &Context,
    tree: &BoxTree,
    images: &HashMap<donnatella_dom::NodeId, Image>,
    metrics: &PangoMetrics,
) {
    let resources = ImageResources { elements: images, markers: &HashMap::new(), posters: &HashMap::new(), text_ink: None, progress_position: None };
    paint_root(cr, tree, &resources, Some(metrics));
}

/// Total paintable height: the root box height plus any overflowing
/// descendants (relevant when `height: 100%` fixes the root box to the
/// viewport height but content is taller).
pub fn content_height(tree: &BoxTree) -> f64 {
    fn max_bottom(b: &BoxNode, acc: &mut f64) {
        if b.table_cell_fully_collapsed {
            return;
        }
        *acc = acc.max(b.y + b.height);
        let clipped = b.overflow_clip_axes()[1];
        if !clipped {
            if let Some(marker) = &b.outside_marker {
                *acc = acc.max(marker.y + marker.height);
            }
        }
        let fieldset = b.fieldset_content_viewport().is_some();
        for c in &b.children {
            if !clipped || (fieldset && c.rendered_legend) {
                max_bottom(c, acc);
            }
        }
    }
    let mut acc = tree.root.height;
    max_bottom(&tree.root, &mut acc);
    acc
}

/// Widest right edge of any box (content that overflows the viewport width
/// horizontally).
pub fn content_width(tree: &BoxTree) -> f64 {
    fn max_right(b: &BoxNode, acc: &mut f64) {
        if b.table_cell_fully_collapsed {
            return;
        }
        *acc = acc.max(b.x + b.width);
        let clipped = b.overflow_clip_axes()[0];
        let fieldset = b.fieldset_content_viewport().is_some();
        for c in &b.children {
            if !clipped || (fieldset && c.rendered_legend) {
                max_right(c, acc);
            }
        }
    }
    let mut acc = tree.root.width;
    max_right(&tree.root, &mut acc);
    acc
}

fn clip_overflow(cr: &Context, b: &BoxNode) -> bool {
    clip_overflow_rect(cr, b.overflow_clip_axes(), [b.x, b.y, b.width, b.height])
}

fn clip_overflow_rect(cr: &Context, [horizontal, vertical]: [bool; 2], [x, y, width, height]: [f64; 4]) -> bool {
    if !horizontal && !vertical {
        return false;
    }
    cr.save().unwrap();
    let (left, top, right, bottom) = cr.clip_extents().unwrap();
    let (x, w) = if horizontal { (x, width) } else { (left, right - left) };
    let (y, h) = if vertical { (y, height) } else { (top, bottom - top) };
    cr.rectangle(x, y, w, h);
    cr.clip();
    true
}

/// A side caption belongs to the wrapper, not to the grid's overflow clip.
fn clip_side_caption_grid(cr: &Context, table: &BoxNode, child: &BoxNode) -> bool {
    use donnatella_layout::CaptionSide;
    let Some([gx, gy, width, height]) = table.table_grid_rect else { return false };
    if child.kind != BoxKind::TableRow || !table.children.iter().any(|caption| {
        matches!(caption.props.caption_side, CaptionSide::Left | CaptionSide::Right)
    }) { return false; }
    let [horizontal, vertical] = table.overflow_clip_axes();
    if !horizontal && !vertical { return false; }
    cr.save().unwrap();
    let (left, top, right, bottom) = cr.clip_extents().unwrap();
    let (x, w) = if horizontal { (table.x + gx, width) } else { (left, right - left) };
    let (y, h) = if vertical { (table.y + gy, height) } else { (top, bottom - top) };
    cr.rectangle(x, y, w, h);
    cr.clip();
    true
}

fn filtered_canvas_color(tree: &BoxTree) -> Option<Color> {
    tree.root.props.filter_invert.filter(|amount| *amount > 0.0)?;
    tree.root.props.background.filter(|color| color.a > 0.0)
}

fn paint_root(
    cr: &Context,
    tree: &BoxTree,
    images: &ImageResources<'_>,
    metrics: Option<&PangoMetrics>,
) {
    let root = &tree.root;
    if let Some(color) = filtered_canvas_color(tree) {
        paint_box_content(cr, root, root.width, images, metrics, Some(color), Layer::Root);
    } else {
        paint_box(cr, root, root.width, images, metrics, Layer::Root);
    }
}

/// Paint one box. Handles `visibility` (hidden boxes are skipped, but their
/// children may override back to `visible`) and `opacity` (paints the subtree
/// into a group, then composites with alpha).
fn paint_box(
    cr: &Context,
    b: &BoxNode,
    containing: f64,
    images: &ImageResources<'_>,
    metrics: Option<&PangoMetrics>,
    layer: Layer,
) {
    if b.table_cell_fully_collapsed {
        return;
    }
    paint_transformed(cr, b, || match b.clip_path_rect() {
        Some([x, y, width, height]) => {
            cr.save().unwrap();
            cr.rectangle(x, y, width, height);
            cr.clip();
            paint_box_content(cr, b, containing, images, metrics, None, layer);
            cr.restore().unwrap();
        }
        None => paint_box_content(cr, b, containing, images, metrics, None, layer),
    });
}

/// Paint a box's content through its CSS `transform`, if any. Transforms are
/// paint-time only: the whole subtree is drawn through the matrix (layout
/// positions, hit testing and getBoundingClientRect are unaffected — a
/// documented deviation). Degenerate matrices (e.g. scale(0)) collapse the
/// element to zero area; cairo rejects non-invertible matrices, so nothing
/// is painted for those.
fn paint_transformed(cr: &Context, b: &BoxNode, paint: impl FnOnce()) {
    match donnatella_layout::box_tree::transform_matrix(&b.props, b.x, b.y, b.width, b.height) {
        Some(m) if m.iter().all(|v| v.is_finite()) && (m[0] * m[3] - m[1] * m[2]).abs() > 1e-12 => {
            cr.save().unwrap();
            cr.transform(cairo::Matrix::new(m[0], m[1], m[2], m[3], m[4], m[5]));
            paint();
            cr.restore().unwrap();
        }
        Some(_) => {}
        None => paint(),
    }
}

fn paint_box_content(
    cr: &Context,
    b: &BoxNode,
    containing: f64,
    images: &ImageResources<'_>,
    metrics: Option<&PangoMetrics>,
    canvas_color: Option<Color>,
    layer: Layer,
) {
    if matches!(layer, Layer::Level(_)) {
        let axes = b.overflow_clip_axes();
        let fieldset_viewport = b.fieldset_content_viewport();
        let clip = fieldset_viewport.is_none() && clip_overflow(cr, b);
        paint_children(cr, b, images, metrics, layer, true, fieldset_viewport, axes);
        if clip {
            cr.restore().unwrap();
        }
        return;
    }
    let invert = b.props.filter_invert.filter(|amount| *amount > 0.0);
    let visible = b.props.visibility == Visibility::Visible;
    let grouped = invert.is_some() || (visible && b.props.opacity < 1.0);
    if b.props.opacity <= 0.0 && (visible || invert.is_some()) {
        return;
    }
    if grouped {
        // Cairo sizes the group by the current clip. Restrict it to the
        // vertical band that can receive ink before creating a surface.
        cr.save().unwrap();
        let ink = if canvas_color.is_none() { ink_band(b) } else { None };
        if let Some([top, bottom]) = ink {
            let (left, _, right, _) = cr.clip_extents().unwrap();
            cr.rectangle(left, top, right - left, bottom - top);
            cr.clip();
        }
        cr.push_group();
        if let Some(color) = canvas_color {
            set_color(cr, color);
            cr.paint().unwrap();
        }
    }
    if visible {
        paint_box_inner(cr, b, containing, images, metrics, canvas_color.is_none(), layer);
        paint_outlines(cr, b);
    } else {
        if b.table_cell_clip {
            cr.save().unwrap();
            cr.rectangle(b.x, b.y, b.width, b.height);
            cr.clip();
        }
        for (child, below) in donnatella_layout::paint_order(b, layer) {
            paint_box(cr, child, b.width, images, metrics, below);
        }
        if b.table_cell_clip {
            cr.restore().unwrap();
        }
    }
    if grouped {
        if let Some(amount) = invert {
            let group = cr.pop_group().unwrap();
            cr.set_source(invert_group(group, amount)).unwrap();
        } else {
            cr.pop_group_to_source().unwrap();
        }
        cr.paint_with_alpha(b.props.opacity).unwrap();
        cr.restore().unwrap();
    }
}

fn invert_group(group: cairo::Pattern, amount: f64) -> cairo::Pattern {
    let pattern = match cairo::SurfacePattern::try_from(group) {
        Ok(pattern) => pattern,
        Err(group) => return group,
    };
    let Some(mut surface) = pattern.surface().ok().and_then(|surface| ImageSurface::try_from(surface).ok()) else {
        return pattern.as_ref().clone();
    };
    if surface.format() != Format::ARgb32 || surface.width() == 0 || surface.height() == 0 {
        return pattern.as_ref().clone();
    }
    let matrix = pattern.matrix();
    // Release the pattern's reference so Cairo lets us edit the group
    // surface in place. This also preserves its device scale and offset.
    drop(pattern);
    let width = surface.width() as usize * 4;
    let stride = surface.stride() as usize;
    if let Ok(mut data) = surface.data() {
        let slope = 1.0 - 2.0 * amount;
        for row in data.chunks_exact_mut(stride) {
            for pixel in row[..width].chunks_exact_mut(4) {
                let [alpha, red, green, blue] = u32::from_ne_bytes(pixel.try_into().unwrap()).to_be_bytes();
                // Cairo stores premultiplied channels. Invert against
                // alpha so transparent pixels stay transparent.
                let intercept = f64::from(alpha) * amount;
                let invert = |channel: u8| (intercept + f64::from(channel) * slope).round() as u8;
                let argb = u32::from_be_bytes([alpha, invert(red), invert(green), invert(blue)]);
                pixel.copy_from_slice(&argb.to_ne_bytes());
            }
        }
    }
    let pattern = cairo::SurfacePattern::create(surface);
    pattern.set_matrix(matrix);
    pattern.as_ref().clone()
}

/// The vertical extent a subtree can paint in, with generous room for glyphs
/// and markers that overhang their boxes. `None` when it is not known.
fn ink_band(b: &BoxNode) -> Option<[f64; 2]> {
    fn grow(b: &BoxNode, band: &mut [f64; 2]) -> bool {
        if b.table_cell_fully_collapsed {
            return true;
        }
        // Collapsed borders straddle the table's edge.
        if !b.collapsed_borders.is_empty() || b.props.outline.is_some() || b.table_group_outlines.is_some() {
            return false;
        }
        let em = b.props.font.size_px;
        let lines = b.alt_text.as_ref().map_or(1, |alt| alt.lines().count().max(1));
        let margin = 4.0 * em * lines as f64 + 16.0;
        band[0] = band[0].min(b.y - margin);
        band[1] = band[1].max(b.y + b.height + margin);
        if let Some([top, bottom]) = shadow::outer_vertical_extent(b) {
            band[0] = band[0].min(top);
            band[1] = band[1].max(bottom);
        }
        if b.outside_marker.as_ref().is_some_and(|marker| !grow_child(marker, band)) {
            return false;
        }
        b.overflow_clip_axes()[1] || b.children.iter().all(|child| grow_child(child, band))
    }
    fn grow_child(b: &BoxNode, band: &mut [f64; 2]) -> bool {
        // A transform can move descendants anywhere.
        donnatella_layout::box_tree::transform_matrix(&b.props, b.x, b.y, b.width, b.height).is_none()
            && grow(b, band)
    }
    let mut band = [f64::INFINITY, f64::NEG_INFINITY];
    (grow(b, &mut band) && band.iter().all(|edge| edge.is_finite()))
        .then(|| [band[0].floor(), band[1].ceil()])
}

fn paint_outlines(cr: &Context, b: &BoxNode) {
    if b.props.visibility != Visibility::Visible {
        return;
    }
    if let Some(groups) = b.table_group_outlines.as_deref() {
        for group in groups {
            let [x, y, width, height] = group.rect;
            let mut outline = group.outline;
            outline.color.a *= group.opacity;
            paint_outline(cr, [b.x + x, b.y + y, width, height], &outline, group.em, [0.0; 4]);
        }
    }
    if !matches!(b.kind, BoxKind::TextRun | BoxKind::Marker) {
        if let Some(outline) = b.props.outline.as_deref() {
            paint_outline(cr, [b.x, b.y, b.width, b.height], outline, b.props.font.size_px, radius_px(&b.props));
        }
    }
}

fn paint_outline(
    cr: &Context, [x, y, width, height]: [f64; 4], outline: &Outline, em: f64, radius: [f64; 4],
) {
    let w = outline.width.to_px(em, 16.0, None);
    let offset = match outline.offset {
        OutlineOffset::Length(offset) => offset.to_px(em, 16.0, None),
        OutlineOffset::Inset => -w,
    };
    if !w.is_finite() || !offset.is_finite() || w <= 0.0 || outline.color.a <= 0.0 {
        return;
    }
    let dx = offset.max(-width / 2.0);
    let dy = offset.max(-height / 2.0);
    let inner = [x - dx, y - dy, width + 2.0 * dx, height + 2.0 * dy];
    let radius = radius.map(|corner| corner.min(width.min(height) / 2.0));
    let rounded = radius.iter().any(|&corner| corner > 0.0);
    cr.save().unwrap();
    set_color(cr, outline.color);
    let stroke = |distance: f64, line_width: f64| {
        let x = inner[0] - distance;
        let y = inner[1] - distance;
        let width = inner[2] + 2.0 * distance;
        let height = inner[3] + 2.0 * distance;
        if rounded {
            // Stroke parallel to the border edge at the outline band's center.
            // Keep square corners square when offsetting the rounded ones.
            let outset = dx.min(dy) + distance;
            let radius = radius.map(|corner| if corner > 0.0 { (corner + outset).max(0.0) } else { 0.0 });
            rounded_rect(cr, x, y, width, height, radius);
        } else {
            cr.rectangle(x, y, width, height);
        }
        cr.set_line_width(line_width);
        cr.stroke().unwrap();
    };
    match outline.style {
        BorderStyle::Dashed => {
            cr.set_dash(&[w * 3.0, w * 2.0], 0.0);
            stroke(w / 2.0, w);
        }
        BorderStyle::Dotted => {
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_dash(&[0.0, w * 2.0], 0.0);
            stroke(w / 2.0, w);
        }
        BorderStyle::Double if w >= 3.0 => {
            stroke(w / 6.0, w / 3.0);
            stroke(w * 5.0 / 6.0, w / 3.0);
        }
        BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge => {
            let [left, top, width, height] = inner;
            let right = left + width;
            let bottom = top + height;
            let outside = [[left - w, top - w], [right + w, top - w],
                [right + w, bottom + w], [left - w, bottom + w]];
            let inside = [[left, top], [right, top], [right, bottom], [left, bottom]];
            let sides = [(left - w, top - w, width + 2.0 * w, w),
                (right, top - w, w, height + 2.0 * w),
                (left - w, bottom, width + 2.0 * w, w),
                (left - w, top - w, w, height + 2.0 * w)];
            for (side, rect) in sides.into_iter().enumerate() {
                cr.save().unwrap();
                let next = (side + 1) % 4;
                cr.move_to(outside[side][0], outside[side][1]);
                for [x, y] in [outside[next], inside[next], inside[side]] {
                    cr.line_to(x, y);
                }
                cr.close_path();
                cr.clip();
                if outline.style == BorderStyle::Groove {
                    paint_groove_side(cr, side, rect, outline.color);
                } else {
                    paint_relief_side(cr, outline.style, side, rect, outline.color);
                }
                cr.restore().unwrap();
            }
        }
        _ => stroke(w / 2.0, w),
    }
    cr.restore().unwrap();
}

/// Rounded-rectangle path (corner radii: [tl, tr, br, bl]).
fn rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: [f64; 4]) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let (tl, tr, br, bl) = (r[0].min(w / 2.0).min(h / 2.0), r[1].min(w / 2.0).min(h / 2.0), r[2].min(w / 2.0).min(h / 2.0), r[3].min(w / 2.0).min(h / 2.0));
    cr.new_path();
    cr.move_to(x + tl, y);
    cr.line_to(x + w - tr, y);
    if tr > 0.0 {
        cr.arc(x + w - tr, y + tr, tr, -FRAC_PI_2, 0.0);
    }
    cr.line_to(x + w, y + h - br);
    if br > 0.0 {
        cr.arc(x + w - br, y + h - br, br, 0.0, FRAC_PI_2);
    }
    cr.line_to(x + bl, y + h);
    if bl > 0.0 {
        cr.arc(x + bl, y + h - bl, bl, FRAC_PI_2, PI);
    }
    cr.line_to(x, y + tl);
    if tl > 0.0 {
        cr.arc(x + tl, y + tl, tl, PI, 1.5 * PI);
    }
    cr.close_path();
}

fn radius_px(props: &ResolvedProps) -> [f64; 4] {
    let em = props.font.size_px;
    [
        props.border_radius[0].to_px(em, 16.0, None),
        props.border_radius[1].to_px(em, 16.0, None),
        props.border_radius[2].to_px(em, 16.0, None),
        props.border_radius[3].to_px(em, 16.0, None),
    ]
}

fn paint_gauge(
    cr: &Context,
    b: &BoxNode,
    gauge: donnatella_layout::box_tree::GaugeAppearance,
    containing: f64,
    progress_position: Option<f64>,
) {
    let border = border_px(&b.props);
    let padding = padding_px(&b.props, containing);
    let [top, right, bottom, left] = std::array::from_fn(|side| border[side] + padding[side]);
    let (x, y, w, h) = (b.x + left, b.y + top, b.width - left - right, b.height - top - bottom);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    cr.save().unwrap();
    rounded_rect(cr, x, y, w, h, [h.min(w) / 4.0; 4]);
    cr.clip();
    cr.set_source_rgb(0.86, 0.87, 0.89);
    cr.paint().unwrap();
    let reverse = b.props.direction_rtl ^ (b.props.writing_mode == WritingMode::SidewaysLr);
    let (offset, fill) = match gauge.fraction {
        Some(fraction) if reverse => (1.0 - fraction, fraction),
        Some(fraction) => (0.0, fraction),
        None => {
            let fill = 0.36;
            let position = progress_position.unwrap_or(0.5).clamp(0.0, 1.0);
            let position = if reverse { 1.0 - position } else { position };
            ((1.0 - fill) * position, fill)
        }
    };
    set_color(cr, gauge.accent);
    if b.props.writing_mode.is_vertical() {
        cr.rectangle(x, y + h * offset, w, h * fill);
    } else {
        cr.rectangle(x + w * offset, y, w * fill, h);
    }
    cr.fill().unwrap();
    cr.restore().unwrap();
}

fn paint_video_poster(
    cr: &Context,
    b: &BoxNode,
    poster: &Image,
    layout_for: &dyn Fn(&str) -> pango::Layout,
) {
    if b.width <= 0.0 || b.height <= 0.0 || poster.width == 0 || poster.height == 0 {
        return;
    }
    let width = f64::from(poster.width);
    let height = f64::from(poster.height);
    let scale = (b.width / width).min(b.height / height);
    let (width, height) = (width * scale, height * scale);
    paint_image(cr, poster, b.x + (b.width - width) / 2.0, b.y + (b.height - height) / 2.0, width, height);
    if let Some(label) = &b.control_label {
        let bar = b.height.min(28.0);
        let top = b.y + b.height - bar;
        cr.rectangle(b.x, top, b.width, bar);
        cr.set_source_rgba(0.12, 0.12, 0.12, 0.82);
        cr.fill().unwrap();
        let layout = layout_for(label);
        let (_, label_height) = layout.pixel_size();
        cr.move_to(b.x + 8.0, top + (bar - f64::from(label_height)) / 2.0);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        pangocairo::functions::show_layout(cr, &layout);
    }
}

fn paint_form_control(
    cr: &Context,
    control: &BoxNode,
    label: &str,
    layout_for: &dyn Fn(&str) -> pango::Layout,
) {
    use donnatella_css::logical::PhysicalSide;
    use donnatella_layout::box_tree::ControlKind;

    let (x, y, w, h) = (control.x, control.y, control.width, control.height);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let appearance = control.control_appearance;
    let disabled = appearance.disabled;
    let focused = control.focused && !disabled;
    let accent = if disabled { (0.52, 0.52, 0.52) } else { (0.10, 0.45, 0.91) };
    let surface = if disabled { 0.93 } else { 1.0 };

    if let Some(color) = appearance.color_swatch {
        cr.rectangle(x + 0.5, y + 0.5, (w - 1.0).max(0.0), (h - 1.0).max(0.0));
        cr.set_source_rgb(surface, surface, surface);
        cr.fill_preserve().unwrap();
        if focused {
            cr.set_source_rgb(accent.0, accent.1, accent.2);
        } else {
            cr.set_source_rgb(0.46, 0.46, 0.46);
        }
        cr.set_line_width(1.0);
        cr.stroke().unwrap();
        let inset = (w.min(h) / 4.0).min(4.0);
        cr.rectangle(x + inset, y + inset, w - 2.0 * inset, h - 2.0 * inset);
        cr.set_source_rgb(0.74, 0.74, 0.74);
        cr.fill_preserve().unwrap();
        set_color(cr, color);
        cr.fill().unwrap();
        return;
    }

    if let Some(track) = control.range_track() {
        let [start_x, start_y] = track.start;
        let [end_x, end_y] = track.end;
        let radius = track.radius;
        let [thumb_x, thumb_y] = track.point(appearance.range_fraction);
        cr.set_line_width(radius.min(4.0));
        cr.set_source_rgb(0.74, 0.74, 0.74);
        cr.move_to(start_x, start_y);
        cr.line_to(end_x, end_y);
        cr.stroke().unwrap();
        cr.set_source_rgb(accent.0, accent.1, accent.2);
        cr.move_to(start_x, start_y);
        cr.line_to(thumb_x, thumb_y);
        cr.stroke().unwrap();

        let ticks = control.range_tick_fractions();
        if !ticks.is_empty() {
            let horizontal = matches!(appearance.range_start, Some(PhysicalSide::Left | PhysicalSide::Right));
            let length = radius * 1.5;
            let width = radius.min(1.0);
            let (tick_width, tick_height) = if horizontal { (width, length) } else { (length, width) };
            cr.save().unwrap();
            cr.rectangle(x, y, w, h);
            cr.clip();
            let gray = if disabled { 0.53 } else { 0.28 };
            cr.set_source_rgb(gray, gray, gray);
            for &fraction in ticks {
                let [tick_x, tick_y] = track.point(fraction);
                cr.rectangle(tick_x - tick_width / 2.0, tick_y - tick_height / 2.0, tick_width, tick_height);
            }
            cr.fill().unwrap();
            cr.restore().unwrap();
        }

        cr.arc(thumb_x, thumb_y, radius, 0.0, std::f64::consts::TAU);
        cr.fill().unwrap();
        if focused {
            cr.rectangle(x - 1.0, y - 1.0, w + 2.0, h + 2.0);
            cr.set_line_width(1.0);
            cr.stroke().unwrap();
        }
        return;
    }

    match appearance.kind {
        ControlKind::Checkbox { checked, .. } | ControlKind::Radio { checked } => {
            let indeterminate = matches!(appearance.kind, ControlKind::Checkbox { indeterminate: true, .. });
            let radio = matches!(appearance.kind, ControlKind::Radio { .. });
            let size = w.min(h);
            let left = x + (w - size) / 2.0;
            let top = y + (h - size) / 2.0;
            let radius = size / 2.0;
            let center_x = left + radius;
            let center_y = top + radius;
            if radio {
                cr.arc(center_x, center_y, radius - 0.5_f64.min(radius), 0.0, std::f64::consts::TAU);
            } else {
                cr.rectangle(left + 0.5, top + 0.5, (size - 1.0).max(0.0), (size - 1.0).max(0.0));
            }
            if (checked || indeterminate) && !radio {
                cr.set_source_rgb(accent.0, accent.1, accent.2);
            } else {
                cr.set_source_rgb(surface, surface, surface);
            }
            cr.fill_preserve().unwrap();
            if focused || checked || indeterminate {
                cr.set_source_rgb(accent.0, accent.1, accent.2);
            } else {
                cr.set_source_rgb(0.46, 0.46, 0.46);
            }
            cr.set_line_width(if focused { 2.0 } else { 1.0 });
            cr.stroke().unwrap();
            if checked && radio {
                cr.arc(center_x, center_y, radius * 0.46, 0.0, std::f64::consts::TAU);
                cr.fill().unwrap();
            } else if indeterminate {
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.set_line_width((size * 0.14).max(1.0));
                cr.move_to(left + size * 0.23, center_y);
                cr.line_to(left + size * 0.77, center_y);
                cr.stroke().unwrap();
            } else if checked {
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.set_line_width((size * 0.14).max(1.0));
                cr.move_to(left + size * 0.22, top + size * 0.52);
                cr.line_to(left + size * 0.41, top + size * 0.70);
                cr.line_to(left + size * 0.78, top + size * 0.31);
                cr.stroke().unwrap();
            }
            return;
        }
        _ => {}
    }

    let styled = control.props.background.is_some_and(|color| color.a > 0.0)
        || (control.props.background_declared && appearance.kind.paints_button_face());
    if styled && focused {
        cr.rectangle(x, y, w, h);
        cr.set_source_rgb(accent.0, accent.1, accent.2);
        cr.set_line_width(2.0);
        cr.stroke().unwrap();
    }
    if !styled {
        // the default face goes inside any styled border, which stands in
        // for the default outline
        let [top, right, bottom, left] = border_px(&control.props);
        let outline = top + right + bottom + left == 0.0 && !control.props.border_declared;
        let surface = if appearance.kind.paints_button_face() && !disabled { 0.91 } else { surface };
        cr.rectangle(x + left, y + top, w - left - right, h - top - bottom);
        cr.set_source_rgb(surface, surface, surface);
        cr.fill_preserve().unwrap();
        if focused {
            cr.set_source_rgb(accent.0, accent.1, accent.2);
        } else {
            cr.set_source_rgb(0.46, 0.46, 0.46);
        }
        cr.set_line_width(if focused { 2.0 } else { 1.0 });
        if outline || focused {
            cr.stroke().unwrap();
        } else {
            cr.new_path();
        }
    }

    let dropdown = matches!(appearance.kind, ControlKind::Select { dropdown: true, .. });
    let date = matches!(appearance.kind, ControlKind::Temporal(_));
    let date_icon_left = date && control.props.direction == donnatella_layout::box_tree::Direction::Rtl;
    if appearance.placeholder {
        cr.set_source_rgb(0.6, 0.6, 0.6);
    } else if disabled {
        cr.set_source_rgb(0.42, 0.42, 0.42);
    } else {
        set_color(cr, control.props.color);
    }
    if dropdown {
        let cx = x + w - 8.0;
        let cy = y + h / 2.0;
        cr.move_to(cx - 3.0, cy - 1.0);
        cr.line_to(cx, cy + 2.0);
        cr.line_to(cx + 3.0, cy - 1.0);
        cr.set_line_width(1.0);
        cr.stroke().unwrap();
    }
    if date && w >= 18.0 && h >= 12.0 {
        let icon_x = if date_icon_left { x + 4.5 } else { x + w - 14.5 };
        let icon_y = y + (h - 10.0) / 2.0;
        cr.save().unwrap();
        cr.set_source_rgb(0.42, 0.42, 0.42);
        cr.set_line_width(1.0);
        if appearance.kind == ControlKind::Temporal(donnatella_dom::TemporalInputKind::Time) {
            let (cx, cy) = (icon_x + 5.0, icon_y + 5.0);
            cr.arc(cx, cy, 5.0, 0.0, std::f64::consts::TAU);
            cr.move_to(cx, cy - 3.0);
            cr.line_to(cx, cy);
            cr.line_to(cx + 2.5, cy);
        } else {
            cr.rectangle(icon_x, icon_y + 1.0, 10.0, 9.0);
            cr.move_to(icon_x, icon_y + 4.0);
            cr.line_to(icon_x + 10.0, icon_y + 4.0);
            for inset in [2.5, 7.5] {
                cr.move_to(icon_x + inset, icon_y);
                cr.line_to(icon_x + inset, icon_y + 3.0);
            }
        }
        cr.stroke().unwrap();
        cr.restore().unwrap();
    }
    control_text::paint_label(cr, control, label, layout_for);
}

fn paint_box_background_image(
    cr: &Context,
    b: &BoxNode,
    images: &ImageResources<'_>,
    border: [f64; 4],
    radius: Option<[f64; 4]>,
    rect: [f64; 4],
) {
    if b.props.background_image.is_none() && b.props.background_gradient.is_none() {
        return;
    }
    let [x, y, width, height] = rect;
    if let Some(radius) = radius {
        cr.save().unwrap();
        rounded_rect(cr, x, y, width, height, radius);
        cr.clip();
    }
    let clip = rect;
    let area = [
        x + border[3],
        y + border[0],
        width - border[3] - border[1],
        height - border[0] - border[2],
    ];
    let position = b.props.background_position;
    let size = b.props.background_size;
    let em = b.props.font.size_px;
    if let Some((_, repeat)) = b.props.background_image.as_ref() {
        if let Some(resource) = b.element.and_then(|node| images.elements.get(&node)) {
            image::paint_element_background_image(cr, resource, area, clip, *repeat, position, size, em);
        }
    }
    if let Some((tokens, repeat)) = b.props.background_gradient.as_ref() {
        if let Some(gradient) = gradient::Gradient::parse(tokens) {
            image::paint_background_gradient(cr, &gradient, area, clip, *repeat, position, size, em);
        }
    }
    if radius.is_some() {
        cr.restore().unwrap();
    }
}

fn paint_table_backgrounds(cr: &Context, table: &BoxNode, images: &ImageResources<'_>) {
    use donnatella_layout::box_tree::TableBackgroundSource;
    if table.table_cell_backgrounds.is_empty() {
        return;
    }
    let antialias = cr.antialias();
    cr.set_antialias(cairo::Antialias::None);
    let mut surfaces = HashMap::new();
    let mut gradients = HashMap::new();
    for background in &table.table_cell_backgrounds {
        let clip = [background.x, background.y, background.width, background.height];
        for layer in &background.layers {
            if let Some(color) = layer.color {
                set_color(cr, color);
                cr.rectangle(clip[0], clip[1], clip[2], clip[3]);
                cr.fill().unwrap();
            }
            let Some(image) = &layer.image else { continue };
            let [x, y, width, height] = image.area;
            let area = [table.x + x, table.y + y, width, height];
            match &image.source {
                TableBackgroundSource::Bitmap(node) => {
                    let surface = surfaces.entry(*node).or_insert_with(|| {
                        images.elements.get(node).and_then(image::background_surface)
                    });
                    if let Some(surface) = surface {
                        image::paint_positioned_background(
                            cr, surface, area, clip, image.repeat, image.position, image.size, image.em,
                        );
                    }
                }
                TableBackgroundSource::Gradient(tokens) => {
                    let gradient = gradients.entry(tokens.as_ptr())
                        .or_insert_with(|| gradient::Gradient::parse(tokens));
                    if let Some(gradient) = gradient {
                        image::paint_background_gradient(
                            cr, gradient, area, clip, image.repeat, image.position, image.size, image.em,
                        );
                    }
                }
            }
        }
    }
    cr.set_antialias(antialias);
}

fn paint_solid_background(
    cr: &Context, b: &BoxNode, containing: f64, bg: Color, rect: [f64; 4], radius: Option<[f64; 4]>,
) {
    let [x, y, width, height] = rect;
    let clipped = b.props.background_clip != BackgroundClip::BorderBox;
    if let Some(radius) = radius {
        if !clipped {
            set_color(cr, bg);
            rounded_rect(cr, x, y, width, height, radius);
            cr.fill().unwrap();
            return;
        }
    }
    let [top, right, bottom, left] = if clipped {
        // Collapsed cells still have used half-borders, even though their
        // borders are painted by the table grid rather than by this box.
        let mut insets = border_px(&b.props);
        if b.props.background_clip == BackgroundClip::ContentBox {
            let basis = if b.kind == BoxKind::TableCell { b.width } else { containing };
            for (inset, padding) in insets.iter_mut().zip(padding_px(&b.props, basis)) {
                *inset += padding;
            }
        }
        insets
    } else {
        [0.0; 4]
    };
    let clip_width = width - left - right;
    let clip_height = height - top - bottom;
    if clip_width <= 0.0 || clip_height <= 0.0 { return; }
    if let Some(radius) = radius {
        cr.save().unwrap();
        rounded_rect(cr, x, y, width, height, radius);
        cr.clip();
    }
    set_color(cr, bg);
    let antialias = (b.kind == BoxKind::TableCell).then(|| cr.antialias());
    if antialias.is_some() {
        // Nearby cells share fractional track boundaries. Their
        // rectangular fills must meet on the same device pixel.
        cr.set_antialias(cairo::Antialias::None);
    }
    cr.rectangle(x + left, y + top, clip_width, clip_height);
    cr.fill().unwrap();
    if let Some(antialias) = antialias {
        cr.set_antialias(antialias);
    }
    if radius.is_some() { cr.restore().unwrap(); }
}

fn paint_box_decoration(cr: &Context, b: &BoxNode, containing: f64, images: &ImageResources<'_>) {
    let border = if b.suppress_border_paint || b.suppress_empty_cell_paint {
        [0.0; 4]
    } else {
        border_px(&b.props)
    };
    let offset = b.fieldset.as_ref().map_or(0.0, |fieldset| fieldset.border_offset);
    let bottom_offset = b.fieldset.as_ref().map_or(0.0, |fieldset| fieldset.border_bottom_offset);
    let left_offset = b.fieldset.as_ref().map_or(0.0, |fieldset| fieldset.border_left_offset);
    let right_offset = b.fieldset.as_ref().map_or(0.0, |fieldset| fieldset.border_right_offset);
    let width = if left_offset != 0.0 || right_offset != 0.0 {
        (b.width - left_offset - right_offset).max(0.0)
    } else { b.width };
    let (x, y, width, height) = if let Some([gx, gy, gw, gh]) = b.table_grid_rect {
        (b.x + gx, b.y + gy, gw, gh)
    } else {
        (b.x + left_offset, b.y + offset, width, (b.height - offset - bottom_offset).max(0.0))
    };
    let radius = radius_px(&b.props);
    let any_radius = radius.iter().any(|&r| r > 0.0);
    // Backgrounds paint under content, including explicitly styled inline
    // text runs whose boxes were flattened from an inline ancestor.
    let paints_background = !b.table_paints_row_color && !b.suppress_empty_cell_paint;
    if paints_background {
        if let Some(bg) = b.props.background.filter(|color| color.a > 0.0) {
            paint_solid_background(cr, b, containing, bg, [x, y, width, height], any_radius.then_some(radius));
        }
        paint_box_background_image(cr, b, images, border, any_radius.then_some(radius), [x, y, width, height]);
    }
    paint_table_backgrounds(cr, b, images);
    shadow::paint_inner(cr, b, [x, y, width, height], radius);
    let cutout = b.fieldset.as_ref().and_then(|fieldset| fieldset.legend_gap).and_then(|[left, top, w, h]| {
        let right = (b.x + left + w).min(x + width);
        let bottom = (b.y + top + h).min(y + height);
        let left = (b.x + left).max(x);
        let top = (b.y + top).max(y);
        (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
    });
    if let Some((gx, gy, gw, gh)) = cutout {
        cr.save().unwrap();
        cr.rectangle(x, y, width, height);
        cr.rectangle(gx, gy, gw, gh);
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        cr.clip();
        cr.set_fill_rule(cairo::FillRule::Winding);
    }
    // border: one rectangle per side, each in its own border-<side>-color,
    // honoring border-style (dashed/dotted via dash patterns, double as two
    // lines; groove as two shaded bands).
    // With uniform widths + equal radii, stroke a rounded outline instead.
    let uniform_border = border.iter().all(|&w| (w - border[0]).abs() < 0.01) && border[0] > 0.0;
    let uniform_radius = radius.iter().all(|&r| (r - radius[0]).abs() < 0.01) && radius[0] > 0.0;
    if uniform_border && uniform_radius && any_radius {
        set_color(cr, b.props.border_color[0]);
        cr.set_line_width(border[0]);
        let inset = border[0] / 2.0;
        rounded_rect(cr, x + inset, y + inset, width - border[0], height - border[0], [radius[0] - inset; 4]);
        cr.stroke().unwrap();
    } else if border.iter().any(|&w| w > 0.0) {
        // [top, right, bottom, left]
        let rects = [
            (x, y, width, border[0]),
            (x + width - border[1], y, border[1], height),
            (x, y + height - border[2], width, border[2]),
            (x, y, border[3], height),
        ];
        let mitred = b.props.border_style.iter().any(|style| {
            matches!(style, BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Ridge)
        });
        let outer = [[x, y], [x + width, y], [x + width, y + height], [x, y + height]];
        let inner = [
            [x + border[3], y + border[0]],
            [x + width - border[1], y + border[0]],
            [x + width - border[1], y + height - border[2]],
            [x + border[3], y + height - border[2]],
        ];
        for i in 0..4 {
            let (x, y, w, h) = rects[i];
            if w <= 0.0 || h <= 0.0 {
                continue;
            }
            if mitred {
                cr.save().unwrap();
                let antialias = cr.antialias();
                cr.set_antialias(cairo::Antialias::None);
                let next = (i + 1) % 4;
                cr.move_to(outer[i][0], outer[i][1]);
                for [x, y] in [outer[next], inner[next], inner[i]] {
                    cr.line_to(x, y);
                }
                cr.close_path();
                cr.clip();
                cr.set_antialias(antialias);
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
            if matches!(style, BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Ridge) {
                paint_relief_side(cr, style, i, (x, y, w, h), b.props.border_color[i]);
            } else if style == BorderStyle::Groove {
                paint_groove_side(cr, i, (x, y, w, h), b.props.border_color[i]);
            } else if style == BorderStyle::Double && (w >= 3.0 || h >= 3.0) {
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
            if mitred {
                cr.restore().unwrap();
            }
        }
    }
    if cutout.is_some() {
        cr.restore().unwrap();
    }
}

fn paint_relief_side(
    cr: &Context,
    style: BorderStyle,
    side: usize,
    (x, y, width, height): (f64, f64, f64, f64),
    color: Color,
) {
    // A pure black relief border needs two visible tones. For other colors,
    // the lit side uses the requested color and the shadow darkens it.
    let (light, dark) = if (color.r, color.g, color.b) == (0, 0, 0) {
        (
            Color { r: 178, g: 178, b: 178, ..color },
            Color { r: 76, g: 76, b: 76, ..color },
        )
    } else {
        (color, table_border::shade(color, 0))
    };
    let top_or_left = matches!(side, 0 | 3);
    let lit = (style != BorderStyle::Inset) == top_or_left;
    let (outer, inner) = if lit { (light, dark) } else { (dark, light) };
    if style != BorderStyle::Ridge {
        set_color(cr, outer);
        cr.rectangle(x, y, width, height);
        cr.fill().unwrap();
        return;
    }
    let (half_width, half_height) = if matches!(side, 0 | 2) {
        (width, height / 2.0)
    } else {
        (width / 2.0, height)
    };
    let (dx, dy) = (width - half_width, height - half_height);
    let (first, second) = if top_or_left { (outer, inner) } else { (inner, outer) };
    set_color(cr, first);
    cr.rectangle(x, y, half_width, half_height);
    cr.fill().unwrap();
    set_color(cr, second);
    cr.rectangle(x + dx, y + dy, half_width, half_height);
    cr.fill().unwrap();
}

fn paint_groove_side(cr: &Context, side: usize, (x, y, w, h): (f64, f64, f64, f64), color: Color) {
    let light = table_border::shade(color, 255);
    let dark = table_border::shade(color, 0);
    let (first, second) = if matches!(side, 0 | 1) { (dark, light) } else { (light, dark) };
    let (dx, dy) = if matches!(side, 0 | 2) { (0.0, h / 2.0) } else { (w / 2.0, 0.0) };
    set_color(cr, first);
    cr.rectangle(x, y, w - dx, h - dy);
    cr.fill().unwrap();
    set_color(cr, second);
    cr.rectangle(x + dx, y + dy, w - dx, h - dy);
    cr.fill().unwrap();
}

fn paint_box_inner(
    cr: &Context,
    b: &BoxNode,
    containing: f64,
    images: &ImageResources<'_>,
    metrics: Option<&PangoMetrics>,
    decorate: bool,
    layer: Layer,
) {
    if let Some(marker) = &b.outside_marker {
        paint_box(cr, marker, b.width, images, metrics, Layer::Normal);
    }
    let make_layout = |cr: &Context, text: &str, font: &FontSpec, letter: f64, word: f64| -> pango::Layout {
        let layout = match metrics {
            Some(m) => m.paint_layout(cr, text, font),
            None => {
                let layout = pangocairo::functions::create_layout(cr);
                layout.set_font_description(Some(&font_description(font)));
                layout.set_text(text);
                layout
            }
        };
        if letter != 0.0 {
            let attrs = pango::AttrList::new();
            attrs.insert(pango::AttrInt::new_letter_spacing((letter * SCALE as f64) as i32));
            layout.set_attributes(Some(&attrs));
        }
        let _ = word; // word spacing is reserved in layout metrics; pango has no word-spacing attr
        layout
    };
    match b.kind {
        BoxKind::Marker if b.natural_size.is_some() => {
            if let Some(image) = b.element.and_then(|id| images.markers.get(&id)) {
                image.paint(cr, b);
            }
            return;
        }
        BoxKind::TextRun | BoxKind::Marker => {
            if b.text.is_empty() {
                return;
            }
            if decorate && b.props.background.is_some() && !b.vertical_text {
                paint_box_decoration(cr, b, containing, images);
            }
            let (x, y) = if b.vertical_text {
                cr.save().unwrap();
                if b.props.writing_mode == WritingMode::SidewaysLr {
                    cr.translate(b.x, b.y + b.height);
                    cr.rotate(-std::f64::consts::FRAC_PI_2);
                } else {
                    cr.translate(b.x + b.width, b.y);
                    cr.rotate(std::f64::consts::FRAC_PI_2);
                }
                (0.0, 0.0)
            } else {
                (b.x, b.y)
            };
            let em = b.props.font.size_px;
            let ls = b.props.letter_spacing.to_px(em, 16.0, None);
            let ws = b.props.word_spacing.to_px(em, 16.0, None);
            let directional = b.props.bidi_overrides.last().map(|scope| override_text(&b.text, scope.1))
                .or_else(|| b.props.resolved_bidi_level.map(|level| bidi_level_text(&b.text, level)));
            let layout = make_layout(cr, directional.as_deref().unwrap_or(&b.text), &b.props.font, if directional.is_some() { 0.0 } else { ls }, ws);
            // Rotated runs carry their own line-height boxes in physical
            // coordinates. Apply half-leading in the glyph coordinate space.
            let y = if b.vertical_text {
                let font_height = font_line_height(&layout.context(), &b.props.font);
                let glyph_top = y + (b.width - font_height) / 2.0;
                if let Some(background) = b.props.background.filter(|_| decorate) {
                    // An inline background covers the font box. Leading
                    // contributes to line layout without expanding that box.
                    set_color(cr, background);
                    cr.rectangle(x, glyph_top, b.height, font_height);
                    cr.fill().unwrap();
                }
                glyph_top
            } else {
                y
            };
            if let Some(text) = directional.as_deref().filter(|_| ls != 0.0) {
                set_override_letter_spacing(&layout, text, ls);
            }
            let mut ink = b.props.color;
            if b.kind == BoxKind::TextRun && b.paints_dom_text() {
                if let Some(visited) = images.text_ink.zip(b.element).and_then(|(colors, node)| colors.get(&node)) {
                    ink.r = visited.r;
                    ink.g = visited.g;
                    ink.b = visited.b;
                }
            }
            if let Some(donnatella_layout::box_tree::FirstLetterColor::Fragment { bytes, color }) =
                b.first_letter_color.as_deref()
            {
                let offset = if directional.is_some() { 3 } else { 0 };
                let start = (bytes.start + offset) as u32;
                let end = (bytes.end + offset) as u32;
                let attrs = layout.attributes().unwrap_or_else(pango::AttrList::new);
                let channel = |value: u8| u16::from(value) * 257;
                let mut foreground = pango::AttrColor::new_foreground(
                    channel(color.r), channel(color.g), channel(color.b),
                );
                foreground.set_start_index(start);
                foreground.set_end_index(end);
                attrs.insert(foreground);
                // Pango uses zero to mean the current drawing alpha.
                // Its smallest nonzero alpha rounds to transparent on an 8-bit surface.
                let alpha_value = ((color.a * 65535.0).round() as u16).max(1);
                let mut alpha = pango::AttrInt::new_foreground_alpha(alpha_value);
                alpha.set_start_index(start);
                alpha.set_end_index(end);
                attrs.insert(alpha);
                layout.set_attributes(Some(&attrs));
            }
            set_color(cr, ink);
            let baseline_offset = if directional.is_some() {
                let logical = make_layout(cr, &b.text, &b.props.font, ls, ws);
                f64::from(logical.baseline() - layout.baseline()) / f64::from(SCALE)
            } else { 0.0 };
            let spacing_offset = if directional.is_some() { -ls / 2.0 } else { 0.0 };
            cr.move_to(x + spacing_offset, y + baseline_offset);
            pangocairo::functions::show_layout(cr, &layout);
            let decoration = &b.props.text_decoration;
            if decoration.underline || decoration.overline || decoration.line_through {
                let (w, h) = layout.pixel_size();
                let (w, h) = (f64::from(w), f64::from(h));
                cr.set_line_width((em / 14.0).max(1.0));
                let line = |offset: f64| {
                    let y = y + baseline_offset + offset;
                    cr.move_to(x, y);
                    cr.line_to(x + w, y);
                    cr.stroke().unwrap();
                };
                let paint = |underline, overline, line_through| {
                    if overline { line(1.0); }
                    if line_through { line(h / 2.0); }
                    if underline { line(h - 2.0); }
                };
                let mut origins = decoration.origins();
                if let Some(inner) = origins.next() {
                    let outer: Vec<_> = origins.collect();
                    for origin in outer.into_iter().rev().chain([inner]) {
                        // Visited ink can also color a line from the same
                        // foreground. Keep independent origins fixed.
                        let color = if origin.color == b.props.color { ink } else { origin.color };
                        set_color(cr, color);
                        paint(origin.underline, origin.overline, origin.line_through);
                    }
                } else {
                    paint(decoration.underline, decoration.overline, decoration.line_through);
                }
            }
            if b.vertical_text { cr.restore().unwrap(); }
            return;
        }
        _ => {}
    }
    if decorate { shadow::paint_outer(cr, b); }
    let fieldset_viewport = b.fieldset_content_viewport();
    let axes = b.overflow_clip_axes();
    let clip = fieldset_viewport.is_none() && clip_overflow(cr, b);
    if decorate {
        paint_box_decoration(cr, b, containing, images);
        if b.focused && (b.is_base_select_option() || b.custom_select_picker
            || matches!(b.generated_pseudo(), Some((_, donnatella_css::PseudoElement::FileSelectorButton))))
        {
            cr.save().unwrap();
            cr.rectangle(b.x + 1.0, b.y + 1.0, (b.width - 2.0).max(0.0), (b.height - 2.0).max(0.0));
            cr.set_source_rgb(0.10, 0.45, 0.91);
            cr.set_line_width(2.0);
            cr.stroke().unwrap();
            cr.restore().unwrap();
        }
        if let Some(gauge) = b.gauge {
            paint_gauge(cr, b, gauge, containing, images.progress_position);
        }
    }
    if b.kind == BoxKind::Replaced {
        if let Some(inline) = &b.inline_svg {
            let [top, right, bottom, left] = border_px(&b.props);
            let [p_top, p_right, p_bottom, p_left] = padding_px(&b.props, containing);
            let content = [
                b.x + left + p_left,
                b.y + top + p_top,
                b.width - left - right - p_left - p_right,
                b.height - top - bottom - p_top - p_bottom,
            ];
            let (doc, root) = &**inline;
            svg::paint_element(cr, doc, *root, b.props.color, content);
            if clip {
                cr.restore().unwrap();
            }
            return;
        }
        if let Some(poster) = b.element.and_then(|el| images.posters.get(&el)) {
            paint_video_poster(cr, b, poster, &|label| {
                make_layout(cr, label, &b.props.font, 0.0, 0.0)
            });
            if clip {
                cr.restore().unwrap();
            }
            return;
        }
        if let Some(img) = b.element.and_then(|el| images.elements.get(&el)) {
            if b.control_appearance.kind != donnatella_layout::box_tree::ControlKind::ImageButtonFallback {
                let content = b.image_button_content_rect()
                    .or_else(|| b.image_content_rect())
                    .unwrap_or([b.x, b.y, b.width, b.height]);
                if let Some(svg) = img.svg().filter(|_| b.props.is_html_image) {
                    image::paint_svg_image(cr, svg, b, content);
                } else if let Some(style) = &b.image_object_style {
                    image::paint_fitted_image(cr, img, b, content, style);
                } else {
                    let [x, y, width, height] = content;
                    paint_image(cr, img, x, y, width, height);
                }
                if clip {
                    cr.restore().unwrap();
                }
                return;
            }
        }
        // no image available: render the alt text if present
        if let Some(alt) = &b.alt_text {
            if !alt.is_empty() {
                let layout = make_layout(cr, alt, &b.props.font, 0.0, 0.0);
                set_color(cr, b.props.color);
                let [x, y, ..] = b.image_content_rect().unwrap_or([b.x, b.y, b.width, b.height]);
                cr.move_to(x, y);
                pangocairo::functions::show_layout(cr, &layout);
            }
            if clip {
                cr.restore().unwrap();
            }
            return;
        }
        if let Some(label) = &b.control_label {
            let font = b.control_placeholder_style.as_ref().map_or(&b.props.font, |style| &style.font);
            paint_form_control(cr, b, label, &|label| make_layout(cr, label, font, 0.0, 0.0));
            if clip {
                cr.restore().unwrap();
            }
            return;
        }
        // broken images: placeholder fill (bg/border already painted above
        // if styled)
        if b.props.background.map(|c| c.a > 0.0).unwrap_or(false) {
            if clip {
                cr.restore().unwrap();
            }
            return; // styled background already painted
        }
        cr.rectangle(b.x, b.y, b.width, b.height);
        cr.set_source_rgb(0.85, 0.85, 0.85);
        cr.fill().unwrap();
        if clip {
            cr.restore().unwrap();
        }
        return;
    }
    let paint_containment_clip = b.paint_containment_rect().is_some_and(|rect| {
        clip_overflow_rect(cr, [true; 2], rect)
    });
    paint_children(cr, b, images, metrics, layer, decorate, fieldset_viewport, axes);
    if paint_containment_clip { cr.restore().unwrap(); }
    if clip {
        cr.restore().unwrap();
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_children(
    cr: &Context,
    b: &BoxNode,
    images: &ImageResources<'_>,
    metrics: Option<&PangoMetrics>,
    layer: Layer,
    decorate: bool,
    fieldset_viewport: Option<[f64; 4]>,
    axes: [bool; 2],
) {
    let order = donnatella_layout::paint_order(b, layer);
    let collapsed = !b.collapsed_borders.is_empty();
    if collapsed && !matches!(layer, Layer::Level(_)) {
        for &(child, _) in &order {
            if table_border::is_background_child(b, child) {
                table_border::paint_part_backgrounds(cr, child, b.width, images);
            }
        }
        table_border::paint(cr, b);
    }
    for &(child, below) in &order {
        let fieldset_clip = fieldset_viewport.is_some_and(|rect| {
            !child.paints_with_fieldset_legend() && clip_overflow_rect(cr, axes, rect)
        });
        let grid_clip = clip_side_caption_grid(cr, b, child);
        let prepainted = (collapsed || !decorate) && table_border::is_background_child(b, child);
        if prepainted {
            paint_transformed(cr, child, || {
                paint_box_inner(cr, child, b.width, images, metrics, false, below);
                paint_outlines(cr, child);
            });
        } else {
            let containing = child.legend_paint_parent_width.unwrap_or(b.width);
            paint_box(cr, child, containing, images, metrics, below);
        }
        if grid_clip { cr.restore().unwrap(); }
        if fieldset_clip { cr.restore().unwrap(); }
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
    render_to_surface_with_resources(
        width, height, tree, ImageResources { elements: images, markers: &HashMap::new(), posters: &HashMap::new(), text_ink: None, progress_position: None }, metrics,
    )
}

/// Render a surface with decoded element and marker images.
pub fn render_to_surface_with_resources(
    width: i32,
    height: i32,
    tree: &BoxTree,
    images: ImageResources<'_>,
    metrics: &PangoMetrics,
) -> Result<ImageSurface, cairo::Error> {
    render_viewport_with_resources(width, height, tree, [0.0, 0.0], images, metrics)
}

/// Render a clipped viewport at a document scroll offset. The canvas
/// background covers the viewport while document boxes move beneath it.
pub fn render_viewport_with_resources(
    width: i32,
    height: i32,
    tree: &BoxTree,
    offset: [f64; 2],
    images: ImageResources<'_>,
    metrics: &PangoMetrics,
) -> Result<ImageSurface, cairo::Error> {
    let surface = ImageSurface::create(Format::ARgb32, width, height)?;
    let cr = Context::new(&surface)?;
    paint_canvas(&cr, tree);
    cr.translate(-offset[0], -offset[1]);
    paint_root(&cr, tree, &images, Some(metrics));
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
    render_to_png_with_resources(
        path, width, height, tree, ImageResources { elements: images, markers: &HashMap::new(), posters: &HashMap::new(), text_ink: None, progress_position: None }, metrics,
    )
}

/// Render a PNG with decoded element and marker images.
pub fn render_to_png_with_resources<P: AsRef<std::path::Path>>(
    path: P,
    width: i32,
    height: i32,
    tree: &BoxTree,
    images: ImageResources<'_>,
    metrics: &PangoMetrics,
) -> std::io::Result<()> {
    let surface = render_to_surface_with_resources(width, height, tree, images, metrics)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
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


/// Compute style once, decode URL marker images, and lay out using both
/// element and marker image dimensions. Pass the returned marker images
/// to the corresponding paint call.
pub fn layout_with_pango_and_marker_images_vh(
    doc: &donnatella_dom::Document,
    css: &str,
    width: f64,
    viewport_height: Option<f64>,
    metrics: &PangoMetrics,
    elements: &HashMap<donnatella_dom::NodeId, Image>,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> (BoxTree, MarkerImages) {
    let element_sizes = elements.iter().map(|(&id, image)| (id, image.natural_size())).collect();
    let unavailable = image::unavailable_images(doc, elements);
    layout_with_responsive_images(doc, css, width, viewport_height, metrics, &element_sizes, &unavailable, loader)
}

/// Lay out with CSS-pixel image dimensions and decoded marker images.
pub fn layout_with_responsive_images(
    doc: &donnatella_dom::Document,
    css: &str,
    width: f64,
    viewport_height: Option<f64>,
    metrics: &PangoMetrics,
    element_sizes: &HashMap<donnatella_dom::NodeId, (u32, u32)>,
    unavailable: &std::collections::HashSet<donnatella_dom::NodeId>,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> (BoxTree, MarkerImages) {
    layout_with_embedded_objects(doc, css, width, viewport_height, metrics, element_sizes, unavailable, &std::collections::HashSet::new(), &std::collections::HashSet::new(), loader)
}

/// Lay out with the objects whose resources were successfully decoded.
pub fn layout_with_embedded_objects(
    doc: &donnatella_dom::Document,
    css: &str,
    width: f64,
    viewport_height: Option<f64>,
    metrics: &PangoMetrics,
    element_sizes: &HashMap<donnatella_dom::NodeId, (u32, u32)>,
    unavailable: &std::collections::HashSet<donnatella_dom::NodeId>,
    objects: &std::collections::HashSet<donnatella_dom::NodeId>,
    object_images: &std::collections::HashSet<donnatella_dom::NodeId>,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> (BoxTree, MarkerImages) {
    let page = donnatella_layout::style_page_for_layout(doc, css, width, viewport_height, metrics);
    layout_styled_page(doc, &page, width, viewport_height, metrics, element_sizes, unavailable, objects, object_images, loader)
}

/// Lay out an already styled page using the same resource sizing as the renderer.
pub fn layout_styled_page(
    doc: &donnatella_dom::Document,
    page: &donnatella_layout::PageStyles,
    width: f64,
    viewport_height: Option<f64>,
    metrics: &PangoMetrics,
    element_sizes: &HashMap<donnatella_dom::NodeId, (u32, u32)>,
    unavailable: &std::collections::HashSet<donnatella_dom::NodeId>,
    objects: &std::collections::HashSet<donnatella_dom::NodeId>,
    object_images: &std::collections::HashSet<donnatella_dom::NodeId>,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> (BoxTree, MarkerImages) {
    let markers = image::collect_marker_images(doc, &page.elements, loader);
    let marker_sizes = markers.iter().map(|(&id, image)| (id, image.intrinsic_size())).collect();
    let sizes = donnatella_layout::box_tree::ImageSizes {
        replaced: element_sizes,
        unavailable,
        markers: &marker_sizes,
        objects,
        object_images,
    };
    let mut tree = page.build_box_tree(doc, sizes);
    donnatella_layout::Layout::new(metrics).run_with_viewport(&mut tree, width, viewport_height);
    (tree, markers)
}
