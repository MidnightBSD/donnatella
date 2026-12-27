//! Minimal SVG rasterizer: parses SVG (XML) with `donnatella-xml` and draws the
//! basic shape set onto a cairo surface (cairo does the actual rasterization
//! of paths). Supports: svg (width/height/viewBox), g (opacity, transform
//! translate/scale/matrix), rect, circle, ellipse, line, polyline,
//! polygon, path (all commands, including arcs), text is
//! skipped. Presentation attributes + `style` declarations: fill,
//! fill-opacity, stroke, stroke-width, stroke-opacity, opacity, display.

use cairo::{Context, Format, ImageSurface};
use donnatella_css::{parse_color, Tokenizer};
use donnatella_dom::{Document, NodeId};
use donnatella_layout::box_tree::MarkerImageSize;

use crate::image::Image;

pub(crate) struct SvgImage {
    doc: Document,
    root: NodeId,
}

impl SvgImage {
    pub(crate) fn parse(src: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(src).ok()?;
        let doc = donnatella_xml::parse(text).ok()?;
        let root = doc.document_element()?;
        (doc.element_name(root)? == "svg").then_some(Self { doc, root })
    }

    pub(crate) fn intrinsic_size(&self) -> MarkerImageSize {
        let width = svg_dimension(&self.doc, self.root, "width");
        let height = svg_dimension(&self.doc, self.root, "height");
        let ratio = width.zip(height).filter(|&(width, height)| width > 0.0 && height > 0.0)
            .map(|(width, height)| width / height)
            .or_else(|| svg_view_box(&self.doc, self.root).map(|[_, _, width, height]| width / height));
        MarkerImageSize { width, height, ratio }
    }

    pub(crate) fn paint(&self, cr: &Context, x: f64, y: f64, width: f64, height: f64) {
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        cr.save().unwrap();
        cr.rectangle(x, y, width, height);
        cr.clip();
        cr.translate(x, y);
        paint_root_background(cr, &self.doc, self.root);
        if let Some([vx, vy, vw, vh]) = svg_view_box(&self.doc, self.root) {
            let scale = (width / vw).min(height / vh);
            cr.translate((width - vw * scale) / 2.0 - vx * scale,
                         (height - vh * scale) / 2.0 - vy * scale);
            cr.scale(scale, scale);
        }
        draw_children(cr, &self.doc, self.root, &style_of(&self.doc, self.root, &Paint::default()));
        cr.restore().unwrap();
    }
}

fn svg_dimension(doc: &Document, root: NodeId, name: &str) -> Option<f64> {
    let attr = doc.get_attribute(root, name)?;
    let value: f64 = attr.trim().trim_end_matches("px").trim().parse().ok()?;
    (value.is_finite() && value >= 0.0).then_some(value)
}

fn svg_view_box(doc: &Document, root: NodeId) -> Option<[f64; 4]> {
    let value = doc.get_attribute(root, "viewBox")?;
    let values = value.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>().ok()?;
    let bounds: [f64; 4] = values.try_into().ok()?;
    (bounds.iter().all(|v| v.is_finite()) && bounds[2] > 0.0 && bounds[3] > 0.0).then_some(bounds)
}

fn paint_root_background(cr: &Context, doc: &Document, root: NodeId) {
    let Some(style) = doc.get_attribute(root, "style") else { return };
    let color = donnatella_css::parse_declarations(style).into_iter()
        .filter(|decl| matches!(decl.name.as_str(), "background" | "background-color"))
        .filter_map(|decl| Some((decl.important, parse_color(&decl.value)?)))
        .max_by_key(|(important, _)| *important);
    if let Some((_, color)) = color {
        crate::set_color(cr, color);
        cr.paint().ok();
    }
}

/// Rasterize SVG source to an RGBA8 image. Returns None on parse failure.
pub fn rasterize_svg(src: &[u8]) -> Option<Image> {
    rasterize_svg_thumbnail(src, None)
}

pub(crate) fn rasterize_svg_thumbnail(src: &[u8], max: Option<u32>) -> Option<Image> {
    let SvgImage { doc, root } = SvgImage::parse(src)?;
    let (w, h, vw, vh, vx, vy) = svg_geometry(&doc, root);
    if w == 0.0 || h == 0.0 {
        return max.is_none().then(|| Image { width: w as u32, height: h as u32, rgba: Vec::new().into() });
    }
    let (pixel_width, pixel_height) = if let Some(max) = max {
        let scale = (f64::from(max) / w.max(h)).min(1.0);
        ((w * scale).round().max(1.0) as i32, (h * scale).round().max(1.0) as i32)
    } else {
        (w as i32, h as i32)
    };
    let mut surface = ImageSurface::create(Format::ARgb32, pixel_width, pixel_height).ok()?;
    let cr = Context::new(&surface).ok()?;
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    cr.paint().ok()?; // transparent background
    if max.is_some() {
        let sx = f64::from(pixel_width) / w;
        let sy = f64::from(pixel_height) / h;
        if !sx.is_finite() || !sy.is_finite() {
            return None;
        }
        cr.scale(sx, sy);
    }
    paint_root_background(&cr, &doc, root);
    if vw > 0.0 && vh > 0.0 {
        let s = (w / vw).min(h / vh);
        cr.translate(-vx * s, -vy * s);
        cr.scale(s, s);
    }
    draw_children(&cr, &doc, root, &style_of(&doc, root, &Paint::default()));
    drop(cr);
    surface.flush();
    let stride = surface.stride() as usize;
    let data = surface.data().ok()?;
    let mut rgba = Vec::with_capacity(pixel_width as usize * pixel_height as usize * 4);
    for y in 0..pixel_height as usize {
        for x in 0..pixel_width as usize {
            let i = y * stride + x * 4;
            let (b, g, r, a) = (data[i], data[i + 1], data[i + 2], data[i + 3]);
            // un-premultiply
            let (r, g, b) = if a == 0 {
                (0, 0, 0)
            } else {
                (
                    ((r as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8,
                    ((g as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8,
                    ((b as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8,
                )
            };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some(Image {
        width: pixel_width as u32,
        height: pixel_height as u32,
        rgba: rgba.into(),
    })
}

fn svg_geometry(doc: &Document, root: NodeId) -> (f64, f64, f64, f64, f64, f64) {
    let [vx, vy, vw, vh] = svg_view_box(doc, root).unwrap_or([0.0, 0.0, 0.0, 0.0]);
    let width = svg_dimension(doc, root, "width");
    let height = svg_dimension(doc, root, "height");
    let ratio = vw / vh;
    let ratio = (ratio.is_finite() && ratio > 0.0).then_some(ratio);
    let (width, height) = match (width, height, ratio) {
        (Some(width), Some(height), _) => (width, height),
        (Some(width), None, Some(ratio)) => (width, width / ratio),
        (None, Some(height), Some(ratio)) => (height * ratio, height),
        (None, None, Some(ratio)) => {
            let width = 300.0_f64.min(150.0 * ratio);
            (width, width / ratio)
        }
        (width, height, None) => (width.unwrap_or(300.0), height.unwrap_or(150.0)),
    };
    (width, height, vw, vh, vx, vy)
}

#[derive(Clone, Debug)]
struct Paint {
    fill: Option<(u8, u8, u8, f64)>, // rgb + opacity
    stroke: Option<(u8, u8, u8, f64)>,
    stroke_width: f64,
    opacity: f64,
    /// The `color` property, for `currentColor`.
    color: (u8, u8, u8, f64),
    even_odd: bool,
}

impl Default for Paint {
    fn default() -> Self {
        Paint {
            fill: Some((0, 0, 0, 1.0)), // SVG default fill is black
            stroke: None,
            stroke_width: 1.0,
            opacity: 1.0,
            color: (0, 0, 0, 1.0),
            even_odd: false,
        }
    }
}

fn style_of(doc: &Document, el: NodeId, parent: &Paint) -> Paint {
    let mut p = parent.clone();
    let mut apply = |prop: &str, val: &str| {
        let val = val.trim();
        match prop {
            "fill" => {
                if val == "none" {
                    p.fill = None;
                } else if val.eq_ignore_ascii_case("currentcolor") {
                    p.fill = Some(p.color);
                } else {
                    let toks = Tokenizer::tokenize(val);
                    if let Some(c) = parse_color(&toks) {
                        p.fill = Some((c.r, c.g, c.b, c.a));
                    }
                }
            }
            "fill-opacity" => {
                if let Ok(v) = val.parse::<f64>() {
                    if let Some(f) = &mut p.fill {
                        f.3 *= v;
                    }
                }
            }
            "stroke" => {
                if val == "none" {
                    p.stroke = None;
                } else if val.eq_ignore_ascii_case("currentcolor") {
                    p.stroke = Some(p.color);
                } else {
                    let toks = Tokenizer::tokenize(val);
                    if let Some(c) = parse_color(&toks) {
                        p.stroke = Some((c.r, c.g, c.b, c.a));
                    }
                }
            }
            "color" => {
                if let Some(c) = parse_color(&Tokenizer::tokenize(val)) {
                    p.color = (c.r, c.g, c.b, c.a);
                }
            }
            "fill-rule" => p.even_odd = val == "evenodd",
            "stroke-width" => {
                if let Ok(v) = val.trim_end_matches("px").parse::<f64>() {
                    p.stroke_width = v;
                }
            }
            "stroke-opacity" => {
                if let Ok(v) = val.parse::<f64>() {
                    if let Some(s) = &mut p.stroke {
                        s.3 *= v;
                    }
                }
            }
            "opacity" => {
                if let Ok(v) = val.parse::<f64>() {
                    p.opacity *= v;
                }
            }
            "display" => {
                if val == "none" {
                    p.fill = None;
                    p.stroke = None;
                    p.opacity = 0.0;
                }
            }
            _ => {}
        }
    };
    // presentation attributes first, then style="..." overrides
    // `color` comes first: `currentColor` in the others refers to it
    let inline: Vec<(&str, &str)> = doc
        .get_attribute(el, "style")
        .into_iter()
        .flat_map(|s| s.split(';'))
        .filter_map(|decl| decl.split_once(':'))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect();
    if let Some(v) = doc.get_attribute(el, "color") {
        apply("color", v);
    }
    for &(_, v) in inline.iter().filter(|(k, _)| *k == "color") {
        apply("color", v);
    }
    for prop in [
        "fill-rule",
        "fill",
        "fill-opacity",
        "stroke",
        "stroke-width",
        "stroke-opacity",
        "opacity",
        "display",
    ] {
        if let Some(v) = doc.get_attribute(el, prop) {
            apply(prop, v);
        }
    }
    for (k, v) in inline {
        apply(k, v);
    }
    p
}

/// Paint an `<svg>` element that lives inside another document.
pub(crate) fn paint_element(
    cr: &Context,
    doc: &Document,
    root: NodeId,
    color: donnatella_css::Color,
    [x, y, width, height]: [f64; 4],
) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    cr.save().unwrap();
    cr.rectangle(x, y, width, height);
    cr.clip();
    cr.translate(x, y);
    if let Some([vx, vy, vw, vh]) = svg_view_box(doc, root) {
        let scale = (width / vw).min(height / vh);
        cr.translate((width - vw * scale) / 2.0 - vx * scale,
                     (height - vh * scale) / 2.0 - vy * scale);
        cr.scale(scale, scale);
    }
    let current = Paint { color: (color.r, color.g, color.b, color.a), ..Paint::default() };
    draw_children(cr, doc, root, &style_of(doc, root, &current));
    cr.restore().unwrap();
    cr.new_path();
}

fn draw_children(cr: &Context, doc: &Document, el: NodeId, parent: &Paint) {
    for &c in doc.children(el) {
        if let Some(name) = doc.element_name(c) {
            let paint = style_of(doc, c, parent);
            if paint.opacity <= 0.0 {
                continue;
            }
            match name {
                "g" | "svg" | "a" => {
                    let mut child_paint = paint.clone();
                    if let Some(t) = doc.get_attribute(c, "transform") {
                        apply_transform(cr, t);
                        draw_children(cr, doc, c, &child_paint);
                        // undo transform
                        undo_transform(cr, t);
                    } else {
                        draw_children(cr, doc, c, &child_paint);
                    }
                    let _ = &mut child_paint;
                }
                "rect" => draw_rect(cr, doc, c, &paint),
                "circle" => draw_circle(cr, doc, c, &paint),
                "ellipse" => draw_ellipse(cr, doc, c, &paint),
                "line" => draw_line(cr, doc, c, &paint),
                "polyline" | "polygon" => draw_poly(cr, doc, c, name == "polygon", &paint),
                "path" => draw_path(cr, doc, c, &paint),
                _ => {
                    // unknown/container-ish elements: recurse so nested shapes work
                    draw_children(cr, doc, c, &paint);
                }
            }
        }
    }
}

fn num(doc: &Document, el: NodeId, attr: &str, default: f64) -> f64 {
    doc.get_attribute(el, attr)
        .and_then(|v| v.trim().trim_end_matches("px").parse::<f64>().ok())
        .unwrap_or(default)
}

fn set_fill(cr: &Context, paint: &Paint) {
    if let Some((r, g, b, a)) = paint.fill {
        cr.set_source_rgba(
            r as f64 / 255.0,
            g as f64 / 255.0,
            b as f64 / 255.0,
            a * paint.opacity,
        );
    }
}

fn set_stroke(cr: &Context, paint: &Paint) {
    if let Some((r, g, b, a)) = paint.stroke {
        cr.set_source_rgba(
            r as f64 / 255.0,
            g as f64 / 255.0,
            b as f64 / 255.0,
            a * paint.opacity,
        );
        cr.set_line_width(paint.stroke_width);
    }
}

fn fill_stroke(cr: &Context, paint: &Paint, fill: bool, stroke: bool) {
    cr.set_fill_rule(if paint.even_odd { cairo::FillRule::EvenOdd } else { cairo::FillRule::Winding });
    if fill && paint.fill.is_some() {
        set_fill(cr, paint);
        let _ = cr.fill_preserve();
    }
    if stroke && paint.stroke.is_some() {
        set_stroke(cr, paint);
        let _ = cr.stroke();
    } else if fill && paint.fill.is_some() {
        // fill_preserve leaves the path; clear it
        cr.new_path();
    }
}

fn draw_rect(cr: &Context, doc: &Document, el: NodeId, paint: &Paint) {
    let x = num(doc, el, "x", 0.0);
    let y = num(doc, el, "y", 0.0);
    let w = num(doc, el, "width", 0.0);
    let h = num(doc, el, "height", 0.0);
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    cr.rectangle(x, y, w, h);
    fill_stroke(cr, paint, true, true);
}

fn draw_circle(cr: &Context, doc: &Document, el: NodeId, paint: &Paint) {
    let cx = num(doc, el, "cx", 0.0);
    let cy = num(doc, el, "cy", 0.0);
    let r = num(doc, el, "r", 0.0);
    if r <= 0.0 {
        return;
    }
    cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
    fill_stroke(cr, paint, true, true);
}

fn draw_ellipse(cr: &Context, doc: &Document, el: NodeId, paint: &Paint) {
    let cx = num(doc, el, "cx", 0.0);
    let cy = num(doc, el, "cy", 0.0);
    let rx = num(doc, el, "rx", 0.0);
    let ry = num(doc, el, "ry", 0.0);
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    cr.save().ok();
    cr.translate(cx, cy);
    cr.scale(rx, ry);
    cr.arc(0.0, 0.0, 1.0, 0.0, std::f64::consts::TAU);
    cr.restore().ok();
    fill_stroke(cr, paint, true, true);
}

fn draw_line(cr: &Context, doc: &Document, el: NodeId, paint: &Paint) {
    cr.move_to(num(doc, el, "x1", 0.0), num(doc, el, "y1", 0.0));
    cr.line_to(num(doc, el, "x2", 0.0), num(doc, el, "y2", 0.0));
    if paint.stroke.is_some() {
        set_stroke(cr, paint);
        let _ = cr.stroke();
    } else if paint.fill.is_some() {
        set_fill(cr, paint);
        let _ = cr.stroke();
    }
}

fn draw_poly(cr: &Context, doc: &Document, el: NodeId, close: bool, paint: &Paint) {
    let points = doc.get_attribute(el, "points").unwrap_or("");
    let nums: Vec<f64> = points
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter_map(|t| t.parse().ok())
        .collect();
    if nums.len() < 4 {
        return;
    }
    cr.move_to(nums[0], nums[1]);
    let mut i = 2;
    while i + 1 < nums.len() {
        cr.line_to(nums[i], nums[i + 1]);
        i += 2;
    }
    if close {
        cr.close_path();
    }
    fill_stroke(cr, paint, close, true);
}

/// Parse SVG path `d` and replay it on the cairo context.
/// Supports M L H V C S Q T Z (absolute and relative); A is approximated
/// with a straight line to the endpoint.
/// Reads numbers and flags from path data, where separators are optional:
/// `1.5.5-2` is three numbers.
struct PathData<'a> {
    data: &'a str,
    at: usize,
}

impl PathData<'_> {
    fn skip_separators(&mut self) {
        let bytes = self.data.as_bytes();
        while self.at < bytes.len() && (bytes[self.at].is_ascii_whitespace() || bytes[self.at] == b',') {
            self.at += 1;
        }
    }

    fn command(&mut self) -> Option<char> {
        self.skip_separators();
        let c = char::from(*self.data.as_bytes().get(self.at)?);
        c.is_ascii_alphabetic().then(|| {
            self.at += 1;
            c
        })
    }

    fn number(&mut self) -> Option<f64> {
        self.skip_separators();
        let bytes = self.data.as_bytes();
        let start = self.at;
        let digits = |at: &mut usize| {
            while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
                *at += 1;
            }
        };
        let mut at = start;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        digits(&mut at);
        if bytes.get(at) == Some(&b'.') {
            at += 1;
            digits(&mut at);
        }
        if matches!(bytes.get(at), Some(b'e' | b'E')) {
            let mut exponent = at + 1;
            if matches!(bytes.get(exponent), Some(b'+' | b'-')) {
                exponent += 1;
            }
            if bytes.get(exponent).is_some_and(u8::is_ascii_digit) {
                at = exponent;
                digits(&mut at);
            }
        }
        let value = self.data.get(start..at)?.parse::<f64>().ok().filter(|v| v.is_finite())?;
        self.at = at;
        Some(value)
    }

    /// An arc flag is a single `0` or `1`.
    fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let flag = match self.data.as_bytes().get(self.at)? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.at += 1;
        Some(flag)
    }

    fn point(&mut self, origin: (f64, f64)) -> Option<(f64, f64)> {
        Some((origin.0 + self.number()?, origin.1 + self.number()?))
    }
}

/// An elliptical arc from `from` to `to`, converted from the endpoint form to a
/// center and angles (SVG 1.1 appendix F.6).
#[allow(clippy::too_many_arguments)]
fn arc_to(cr: &Context, from: (f64, f64), rx: f64, ry: f64, rotation: f64, large: bool, sweep: bool, to: (f64, f64)) {
    if from == to {
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 {
        cr.line_to(to.0, to.1);
        return;
    }
    let (sin, cos) = rotation.to_radians().sin_cos();
    let (dx, dy) = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let (x, y) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    // radii too small to reach are scaled up
    let scale = (x / rx).powi(2) + (y / ry).powi(2);
    if scale > 1.0 {
        rx *= scale.sqrt();
        ry *= scale.sqrt();
    }
    let denominator = (rx * y).powi(2) + (ry * x).powi(2);
    let factor = (((rx * ry).powi(2) - denominator) / denominator).max(0.0).sqrt();
    let factor = if large == sweep { -factor } else { factor };
    let (cx, cy) = (factor * rx * y / ry, -factor * ry * x / rx);
    let start = ((y - cy) / ry).atan2((x - cx) / rx);
    let end = ((-y - cy) / ry).atan2((-x - cx) / rx);
    cr.save().ok();
    cr.translate(cos * cx - sin * cy + (from.0 + to.0) / 2.0, sin * cx + cos * cy + (from.1 + to.1) / 2.0);
    cr.rotate(rotation.to_radians());
    cr.scale(rx, ry);
    if sweep {
        cr.arc(0.0, 0.0, 1.0, start, end);
    } else {
        cr.arc_negative(0.0, 0.0, 1.0, start, end);
    }
    cr.restore().ok();
}

/// Append the path in `d` to the current cairo path. Drawing stops at the
/// first error, keeping what came before, as SVG requires.
fn trace_path(cr: &Context, d: &str) -> Option<()> {
    let mut data = PathData { data: d, at: 0 };
    let mut current = (0.0, 0.0);
    let mut start = (0.0, 0.0);
    // the last control point of a cubic and of a quadratic, for S and T
    let mut cubic: Option<(f64, f64)> = None;
    let mut quadratic: Option<(f64, f64)> = None;
    let mut command = data.command()?;
    loop {
        let relative = command.is_ascii_lowercase();
        let origin = if relative { current } else { (0.0, 0.0) };
        let reflect = |control: Option<(f64, f64)>| {
            control.map_or(current, |(x, y)| (2.0 * current.0 - x, 2.0 * current.1 - y))
        };
        let (mut next_cubic, mut next_quadratic) = (None, None);
        match command.to_ascii_uppercase() {
            'M' => {
                current = data.point(origin)?;
                start = current;
                cr.move_to(current.0, current.1);
                // further pairs are lines
                command = if relative { 'l' } else { 'L' };
            }
            'L' => {
                current = data.point(origin)?;
                cr.line_to(current.0, current.1);
            }
            'H' => {
                current.0 = origin.0 + data.number()?;
                cr.line_to(current.0, current.1);
            }
            'V' => {
                current.1 = origin.1 + data.number()?;
                cr.line_to(current.0, current.1);
            }
            kind @ ('C' | 'S') => {
                let first = if kind == 'C' { data.point(origin)? } else { reflect(cubic) };
                let second = data.point(origin)?;
                current = data.point(origin)?;
                cr.curve_to(first.0, first.1, second.0, second.1, current.0, current.1);
                next_cubic = Some(second);
            }
            kind @ ('Q' | 'T') => {
                let control = if kind == 'Q' { data.point(origin)? } else { reflect(quadratic) };
                let end = data.point(origin)?;
                // the equivalent cubic
                let toward = |p: (f64, f64)| (p.0 + (control.0 - p.0) * 2.0 / 3.0, p.1 + (control.1 - p.1) * 2.0 / 3.0);
                let (first, second) = (toward(current), toward(end));
                cr.curve_to(first.0, first.1, second.0, second.1, end.0, end.1);
                current = end;
                next_quadratic = Some(control);
            }
            'A' => {
                let (rx, ry, rotation) = (data.number()?, data.number()?, data.number()?);
                let (large, sweep) = (data.flag()?, data.flag()?);
                let end = data.point(origin)?;
                arc_to(cr, current, rx, ry, rotation, large, sweep, end);
                current = end;
            }
            'Z' => {
                cr.close_path();
                current = start;
            }
            _ => return None,
        }
        (cubic, quadratic) = (next_cubic, next_quadratic);
        // a new command, or more arguments for the last one
        data.skip_separators();
        if data.at >= d.len() {
            return Some(());
        }
        match data.command() {
            Some(next) => command = next,
            None if command.eq_ignore_ascii_case(&'z') => return None,
            None => {}
        }
    }
}

fn draw_path(cr: &Context, doc: &Document, el: NodeId, paint: &Paint) {
    let Some(d) = doc.get_attribute(el, "d") else { return };
    cr.new_path();
    let _ = trace_path(cr, d);
    fill_stroke(cr, paint, true, true);
}

fn apply_transform(cr: &Context, t: &str) {
    for part in t.split(')').map(|s| s.trim_start_matches(|c: char| c == '(' || c.is_whitespace())) {
        let name = part.trim_start();
        let args: Vec<f64> = name
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| {
                let end = s.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+').unwrap_or(s.len());
                s[..end].parse().ok()
            })
            .collect();
        let key = name.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>();
        match key.as_str() {
            "translate" => cr.translate(args.first().copied().unwrap_or(0.0), args.get(1).copied().unwrap_or(0.0)),
            "scale" => {
                let sy = args.get(1).copied().unwrap_or(args[0]);
                cr.scale(args.first().copied().unwrap_or(1.0), sy);
            }
            "matrix" if args.len() == 6 => {
                cr.transform(cairo::Matrix::new(args[0], args[1], args[2], args[3], args[4], args[5]));
            }
            _ => {}
        }
    }
}

fn undo_transform(cr: &Context, t: &str) {
    // invert by applying the inverse transform in reverse order
    let parts: Vec<&str> = t.split(')').map(|s| s.trim_start_matches(|c: char| c == '(' || c.is_whitespace())).filter(|s| !s.trim().is_empty()).collect();
    for part in parts.iter().rev() {
        let name = part.trim_start();
        let args: Vec<f64> = name
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| {
                let end = s.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+').unwrap_or(s.len());
                s[..end].parse().ok()
            })
            .collect();
        let key = name.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>();
        match key.as_str() {
            "translate" => cr.translate(-args.first().copied().unwrap_or(0.0), -args.get(1).copied().unwrap_or(0.0)),
            "scale" => {
                let sx = args.first().copied().unwrap_or(1.0);
                let sy = args.get(1).copied().unwrap_or(sx);
                if sx != 0.0 && sy != 0.0 {
                    cr.scale(1.0 / sx, 1.0 / sy);
                }
            }
            "matrix" if args.len() == 6 => {
                let (a, b, c, d, e, f) = (args[0], args[1], args[2], args[3], args[4], args[5]);
                let det = a * d - b * c;
                if det.abs() > 1e-12 {
                    cr.transform(cairo::Matrix::new(d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extents(d: &str) -> [f64; 4] {
        let surface = ImageSurface::create(Format::ARgb32, 1, 1).unwrap();
        let cr = Context::new(&surface).unwrap();
        trace_path(&cr, d);
        let (x0, y0, x1, y1) = cr.path_extents().unwrap();
        [x0, y0, x1, y1].map(|v| (v * 10.0).round() / 10.0)
    }

    #[test]
    fn path_data_without_separators_repeats_commands_and_draws_arcs() {
        // `.5.5-1` is three numbers; pairs after M are lines
        assert_eq!(extents("M.5.5 2-1 3 4z"), [0.5, -1.0, 3.0, 4.0]);
        assert_eq!(extents("m1 1 2 0 0 2"), [1.0, 1.0, 3.0, 3.0]);
        // a half circle of radius 5, with its flags run together
        assert_eq!(extents("M0 0a5 5 0 0110 0"), [0.0, -5.0, 10.0, 0.0]);
        assert_eq!(extents("M0 0Q5 10 10 0T20 0"), [0.0, -5.0, 20.0, 5.0]);
        // an error keeps what was drawn before it
        assert_eq!(extents("M0 0L4 4L oops"), [0.0, 0.0, 4.0, 4.0]);
    }
}
