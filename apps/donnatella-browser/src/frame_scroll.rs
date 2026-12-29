//! Repaint retained frame viewports after wheel or keyboard input without reloading documents.

use std::collections::HashMap;
use std::sync::Arc;

use donnatella_dom::NodeId;
use donnatella_layout::BoxTree;
use donnatella_render::{Image, ImageResources, MarkerImages, PangoMetrics};
use gtk4::cairo::{self, ImageSurface};

use crate::frames::{DividerAxis, FormPaint, FrameContent, FrameDivider, FrameState};

pub(crate) type Offsets = HashMap<NodeId, (Option<String>, Arc<()>, [f64; 2])>;
pub(crate) type Rect = (f64, f64, f64, f64);

#[derive(Clone, Copy)]
pub(crate) struct WheelInput {
    pub(crate) delta: [f64; 2],
    pub(crate) discrete: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Motion {
    By([f64; 2]),
    To([f64; 2]),
    Page(f64),
    Start,
    End,
    Reveal(Rect),
}

impl Motion {
    pub(crate) fn from_key(key: gtk4::gdk::Key) -> Option<Self> {
        use gtk4::gdk::Key;
        Some(match key {
            Key::Down => Self::By([0.0, 40.0]),
            Key::Up => Self::By([0.0, -40.0]),
            Key::Right => Self::By([40.0, 0.0]),
            Key::Left => Self::By([-40.0, 0.0]),
            Key::Page_Down => Self::Page(1.0),
            Key::Page_Up => Self::Page(-1.0),
            Key::Home => Self::Start,
            Key::End => Self::End,
            _ => return None,
        })
    }

    /// Unclamped destination in the viewport's coordinate space.
    pub(crate) fn target(self, [x, y]: [f64; 2], [viewport_width, viewport_height]: [f64; 2]) -> [f64; 2] {
        match self {
            Self::By([dx, dy]) => [x + dx, y + dy],
            Self::To(target) => target,
            Self::Page(direction) => [x, y + direction * (viewport_height * 0.9).max(40.0)],
            Self::Start => [x, 0.0],
            Self::End => [x, f64::MAX],
            Self::Reveal((left, top, width, height)) => {
                let reveal = |offset: f64, viewport: f64, start: f64, length: f64| {
                    let end = start + length - viewport;
                    offset.clamp(start.min(end), start.max(end))
                };
                [reveal(x, viewport_width, left, width), reveal(y, viewport_height, top, height)]
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollbarAxis {
    Horizontal,
    Vertical,
}

impl ScrollbarAxis {
    pub(crate) fn cursor(self) -> &'static str {
        match self {
            Self::Horizontal => "ew-resize",
            Self::Vertical => "ns-resize",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ScrollbarPart {
    Thumb { grab_offset: f64 },
    Track { target: [f64; 2] },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarHit {
    pub node: NodeId,
    pub axis: ScrollbarAxis,
    pub part: ScrollbarPart,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarDrag {
    pub focus: crate::frames::Focus,
    pub node: NodeId,
    pub generation: u64,
    pub axis: ScrollbarAxis,
    pub grab_offset: f64,
}

#[derive(Clone, Copy)]
struct ScrollbarGeometry {
    axis: ScrollbarAxis,
    track: Rect,
    thumb: Rect,
    max_offset: f64,
    current_offset: f64,
    viewport: f64,
}

fn scrollbar_geometries(frame: &FrameContent) -> Vec<ScrollbarGeometry> {
    if !frame.scrolling {
        return Vec::new();
    }
    let [left, top, width, height] = frame.slot.bounds;
    if width <= 0.0 || height <= 0.0 || frame.image.width == 0 || frame.image.height == 0 {
        return Vec::new();
    }
    let extent = frame.extent();
    let viewport = [f64::from(frame.image.width), f64::from(frame.image.height)];
    let max_offset = [
        (extent[0] - viewport[0]).max(0.0),
        (extent[1] - viewport[1]).max(0.0),
    ];
    let show_x = frame.scrollbars_always || max_offset[0] > 0.0;
    let show_y = frame.scrollbars_always || max_offset[1] > 0.0;
    if !show_x && !show_y {
        return Vec::new();
    }
    let thickness = 8.0_f64.min(width.min(height) / 2.0).max(1.0);
    let mut result = Vec::with_capacity(2);
    let mut add = |axis: ScrollbarAxis, track: Rect, extent: f64, viewport: f64, maximum: f64, offset: f64| {
        let track_length = match axis {
            ScrollbarAxis::Horizontal => track.2,
            ScrollbarAxis::Vertical => track.3,
        };
        if track_length <= 0.0 || viewport <= 0.0 {
            return;
        }
        let thumb_length = if extent <= 0.0 {
            track_length
        } else {
            (track_length * viewport / extent).clamp(16.0_f64.min(track_length), track_length)
        };
        let travel = (track_length - thumb_length).max(0.0);
        let position = if maximum > 0.0 { offset / maximum * travel } else { 0.0 };
        let thumb = match axis {
            ScrollbarAxis::Horizontal => (track.0 + position, track.1, thumb_length, track.3),
            ScrollbarAxis::Vertical => (track.0, track.1 + position, track.2, thumb_length),
        };
        result.push(ScrollbarGeometry {
            axis,
            track,
            thumb,
            max_offset: maximum,
            current_offset: offset,
            viewport,
        });
    };
    if show_x {
        add(
            ScrollbarAxis::Horizontal,
            (left, top + height - thickness, width - if show_y { thickness } else { 0.0 }, thickness),
            extent[0], viewport[0], max_offset[0], frame.offset[0],
        );
    }
    if show_y {
        add(
            ScrollbarAxis::Vertical,
            (left + width - thickness, top, thickness, height - if show_x { thickness } else { 0.0 }),
            extent[1], viewport[1], max_offset[1], frame.offset[1],
        );
    }
    result
}

fn contains(rect: Rect, x: f64, y: f64) -> bool {
    x >= rect.0 && y >= rect.1 && x < rect.0 + rect.2 && y < rect.1 + rect.3
}

pub(crate) fn scrollbar_hit(state: &FrameState, node: Option<NodeId>, x: f64, y: f64) -> Option<ScrollbarHit> {
    if state.presented != state.generation {
        return None;
    }
    for frame in state.content.iter().filter(|frame| node.is_none_or(|node| frame.slot.node == node)) {
        for bar in scrollbar_geometries(frame) {
            if !contains(bar.track, x, y) {
                continue;
            }
            let coordinate = match bar.axis {
                ScrollbarAxis::Horizontal => x,
                ScrollbarAxis::Vertical => y,
            };
            let start = match bar.axis {
                ScrollbarAxis::Horizontal => bar.thumb.0,
                ScrollbarAxis::Vertical => bar.thumb.1,
            };
            let part = if contains(bar.thumb, x, y) {
                ScrollbarPart::Thumb { grab_offset: coordinate - start }
            } else {
                let direction = if coordinate < start { -1.0 } else { 1.0 };
                let mut target = [0.0, 0.0];
                target[0] = frame.offset[0];
                target[1] = frame.offset[1];
                let index = usize::from(bar.axis == ScrollbarAxis::Vertical);
                target[index] = (bar.current_offset + direction * bar.viewport * 0.9)
                    .clamp(0.0, bar.max_offset);
                ScrollbarPart::Track { target }
            };
            return Some(ScrollbarHit { node: frame.slot.node, axis: bar.axis, part });
        }
    }
    None
}

pub(crate) fn dragged_offset(
    frame: &FrameContent,
    axis: ScrollbarAxis,
    grab_offset: f64,
    x: f64,
    y: f64,
) -> [f64; 2] {
    let mut target = frame.offset;
    let Some(bar) = scrollbar_geometries(frame).into_iter().find(|bar| bar.axis == axis) else {
        return target;
    };
    let coordinate = match axis {
        ScrollbarAxis::Horizontal => x,
        ScrollbarAxis::Vertical => y,
    };
    let track_start = match axis {
        ScrollbarAxis::Horizontal => bar.track.0,
        ScrollbarAxis::Vertical => bar.track.1,
    };
    let track_length = match axis {
        ScrollbarAxis::Horizontal => bar.track.2,
        ScrollbarAxis::Vertical => bar.track.3,
    };
    let thumb_length = match axis {
        ScrollbarAxis::Horizontal => bar.thumb.2,
        ScrollbarAxis::Vertical => bar.thumb.3,
    };
    let travel = (track_length - thumb_length).max(0.0);
    let fraction = if travel > 0.0 {
        ((coordinate - track_start - grab_offset) / travel).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let index = usize::from(axis == ScrollbarAxis::Vertical);
    target[index] = fraction * bar.max_offset;
    target
}

pub(crate) struct Scene {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) page: Option<PagePaint>,
    pub(crate) dividers: Vec<FrameDivider>,
}

pub(crate) struct PagePaint {
    pub(crate) tree: Arc<BoxTree>,
    pub(crate) blink: Option<BoxTree>,
    pub(crate) marquee_offsets: HashMap<NodeId, [f64; 2]>,
    pub(crate) images: HashMap<NodeId, Image>,
    pub(crate) markers: MarkerImages,
    pub(crate) posters: HashMap<NodeId, Image>,
    pub(crate) text_ink: HashMap<NodeId, donnatella_css::Color>,
    pub(crate) focus: Vec<crate::image_map::FocusOutline>,
    pub(crate) blink_focus: Vec<crate::image_map::FocusOutline>,
}

impl PagePaint {
    pub(crate) fn visual_tree(&self) -> Arc<BoxTree> {
        if self.marquee_offsets.is_empty() {
            return Arc::clone(&self.tree);
        }
        let mut tree = BoxTree { root: self.tree.root.clone() };
        donnatella_layout::marquee::apply_offsets(&mut tree, &self.marquee_offsets);
        Arc::new(tree)
    }
}

impl Scene {
    pub(crate) fn render(
        &self,
        children: &[FrameContent],
        metrics: &PangoMetrics,
    ) -> Result<(ImageSurface, Option<ImageSurface>), cairo::Error> {
        self.render_with_child_update(children, metrics, None)
    }

    pub(crate) fn render_with_child_update(
        &self,
        children: &[FrameContent],
        metrics: &PangoMetrics,
        updated: Option<(NodeId, &FormPaint)>,
    ) -> Result<(ImageSurface, Option<ImageSurface>), cairo::Error> {
        let update_for = |child: &FrameContent| updated.filter(|(node, _)| *node == child.slot.node)
            .map(|(_, paint)| paint);
        let visible_images = children.iter().map(|child| {
            (child, update_for(child).map_or(&child.image, |paint| &paint.image))
        });
        let visible = self.render_phase(visible_images.clone(), metrics, false, None)?;
        let alternates: Vec<_> = children.iter().map(|child| {
            if let Some(paint) = update_for(child) {
                paint.blink_image.clone()
            } else {
                child.paint.render_blink_phase(
                    &child.document, &child.tree, &child.nested, child.offset, metrics,
                )
            }
        }).collect();
        if self.page.as_ref().is_none_or(|page| page.blink.is_none())
            && alternates.iter().all(Option::is_none)
        {
            return Ok((visible, None));
        }
        let hidden_images = visible_images.zip(&alternates).map(|((child, image), alternate)| {
            (child, alternate.as_ref().unwrap_or(image))
        });
        let hidden = match self.render_phase(hidden_images, metrics, true, None) {
            Ok(surface) => Some(surface),
            Err(error) => {
                eprintln!("[donnatella] blink render error: {error}");
                None
            }
        };
        Ok((visible, hidden))
    }

    pub(crate) fn render_progress_frame(
        &self,
        children: &[FrameContent],
        metrics: &PangoMetrics,
        position: f64,
        blink: bool,
    ) -> Result<(ImageSurface, Option<ImageSurface>), cairo::Error> {
        let position = Some(position);
        let render_children = |hide_blink| -> Vec<_> {
            children.iter().map(|child| child.paint.render_indicator_frame(
                &child.document, &child.tree, &child.nested, child.offset, metrics, hide_blink, position,
            )).collect()
        };
        let visible = render_children(false);
        let animated = self.render_phase(children.iter().zip(&visible).map(|(child, image)| {
            (child, image.as_ref().unwrap_or(&child.image))
        }), metrics, false, position)?;

        let alternate = if blink {
            let hidden = render_children(true);
            self.render_phase(children.iter().zip(&hidden).map(|(child, image)| {
                (child, image.as_ref().unwrap_or(&child.image))
            }), metrics, true, position).ok()
        } else {
            None
        };
        Ok((animated, alternate))
    }

    fn render_phase<'a>(
        &self,
        children: impl Iterator<Item = (&'a FrameContent, &'a Image)>,
        metrics: &PangoMetrics,
        hidden: bool,
        progress_position: Option<f64>,
    ) -> Result<ImageSurface, cairo::Error> {
        if let Some(page) = &self.page {
            let mut images = page.images.clone();
            for (child, image) in children {
                images.insert(child.slot.node, image_with_scrollbars(child, image)?);
            }
            let shifted;
            let unshifted = page.blink.as_ref().filter(|_| hidden);
            let (tree, focus) = match (unshifted, page.marquee_offsets.is_empty()) {
                (Some(tree), true) => (tree, &page.blink_focus),
                (Some(tree), false) => {
                    let mut tree = BoxTree { root: tree.root.clone() };
                    donnatella_layout::marquee::apply_offsets(&mut tree, &page.marquee_offsets);
                    shifted = Arc::new(tree);
                    (shifted.as_ref(), &page.blink_focus)
                }
                (None, _) => {
                    shifted = page.visual_tree();
                    (shifted.as_ref(), &page.focus)
                }
            };
            let resources = ImageResources {
                elements: &images, markers: &page.markers, posters: &page.posters,
                text_ink: (!crate::visited_links::is_private()).then_some(&page.text_ink),
                progress_position,
            };
            let surface = donnatella_render::render_to_surface_with_resources(
                self.width, self.height, tree, resources, metrics,
            )?;
            if !focus.is_empty() {
                let cr = cairo::Context::new(&surface)?;
                for outline in focus {
                    outline.paint(&cr)?;
                }
            }
            return Ok(surface);
        }

        let surface = ImageSurface::create(cairo::Format::ARgb32, self.width, self.height)?;
        let cr = cairo::Context::new(&surface)?;
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint()?;
        for (child, image) in children {
            let [x, y, width, height] = child.slot.bounds;
            let image = image_with_scrollbars(child, image)?;
            donnatella_render::paint_image(&cr, &image, x, y, width, height);
        }
        paint_dividers(&surface, &self.dividers)?;
        Ok(surface)
    }
}

fn paint_dividers(surface: &ImageSurface, dividers: &[FrameDivider]) -> Result<(), cairo::Error> {
    if dividers.is_empty() { return Ok(()); }
    let cr = cairo::Context::new(surface)?;
    for divider in dividers {
        for &[x, y, width, height] in &divider.border_segments {
            if divider.axis == DividerAxis::Columns {
                cr.set_source_rgb(0.86, 0.87, 0.88);
                cr.rectangle(x, y, 2.0, height);
                cr.fill()?;
                cr.set_source_rgb(0.55, 0.57, 0.60);
                cr.rectangle(x + 2.0, y, 2.0, height);
                cr.fill()?;
            } else {
                cr.set_source_rgb(0.86, 0.87, 0.88);
                cr.rectangle(x, y, width, 2.0);
                cr.fill()?;
                cr.set_source_rgb(0.55, 0.57, 0.60);
                cr.rectangle(x, y + 2.0, width, 2.0);
                cr.fill()?;
            }
        }
    }
    Ok(())
}

fn image_with_scrollbars(frame: &FrameContent, image: &Image) -> Result<Image, cairo::Error> {
    let bars = scrollbar_geometries(frame);
    if bars.is_empty() {
        return Ok(image.clone());
    }
    let [left, top, width, height] = frame.slot.bounds;
    let surface = ImageSurface::create(cairo::Format::ARgb32, image.width as i32, image.height as i32)?;
    {
        let cr = cairo::Context::new(&surface)?;
        donnatella_render::paint_image(&cr, image, 0.0, 0.0, f64::from(image.width), f64::from(image.height));
        cr.scale(f64::from(image.width) / width, f64::from(image.height) / height);
        cr.translate(-left, -top);
        for bar in bars {
            let (tx, ty, tw, th) = bar.track;
            rounded_rect(&cr, tx, ty, tw, th, th.min(tw) / 2.0);
            cr.set_source_rgba(0.76, 0.78, 0.81, 0.78);
            cr.fill_preserve()?;
            cr.set_source_rgba(0.18, 0.20, 0.23, 0.35);
            cr.set_line_width(0.6);
            cr.stroke()?;

            let (x, y, width, height) = bar.thumb;
            rounded_rect(&cr, x + 1.0, y + 1.0, (width - 2.0).max(1.0), (height - 2.0).max(1.0), th.min(tw) / 2.0);
            cr.set_source_rgba(0.28, 0.31, 0.35, 0.82);
            cr.fill_preserve()?;
            cr.set_source_rgba(0.12, 0.14, 0.17, 0.5);
            cr.set_line_width(0.6);
            cr.stroke()?;
        }
    }
    crate::embedded::rgba_image(surface, image.width, image.height).ok_or(cairo::Error::InvalidSize)
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let radius = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    if radius == 0.0 {
        cr.rectangle(x, y, width, height);
        return;
    }
    cr.new_path();
    cr.arc(x + width - radius, y + radius, radius, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + width - radius, y + height - radius, radius, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + radius, y + height - radius, radius, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + radius, y + radius, radius, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
}

/// Repaint the selected frame and its parent page as one transaction so hit
/// testing always uses the offset of the displayed child image.
pub(crate) fn repaint(
    state: &mut FrameState,
    node: NodeId,
    motion: Motion,
) -> Option<(ImageSurface, Option<ImageSurface>)> {
    if state.presented != state.generation {
        return None;
    }
    let scene = state.scene.as_ref()?;
    let index = state.content.iter().position(|frame| frame.slot.node == node)?;
    let frame = &mut state.content[index];
    let target = destination(frame, motion)?;
    let metrics = PangoMetrics::new();
    let previous = (frame.offset, frame.image.clone());
    if !move_to(frame, target, &metrics) {
        return None;
    }
    match scene.render(&state.content, &metrics) {
        Ok(surfaces) => Some(surfaces),
        Err(error) => {
            eprintln!("[donnatella] frame scroll paint error: {error}");
            let frame = &mut state.content[index];
            (frame.offset, frame.image) = previous;
            None
        }
    }
}

/// Paint a wheel move and retain the unused delta for the embedding document.
pub(crate) fn repaint_wheel(
    state: &mut FrameState, node: NodeId, wheel: &mut WheelInput,
) -> Option<(ImageSurface, Option<ImageSurface>)> {
    if state.presented != state.generation { return None; }
    let before = state.child(node)?.offset;
    let surfaces = repaint(state, node, Motion::By(wheel.delta));
    let frame = state.child(node)?;
    let scale = wheel_scale(frame);
    for axis in 0..2 {
        let offset = frame.offset[axis] - before[axis];
        if frame.tree.root.props.stop_scroll_chain[axis] {
            wheel.delta[axis] = 0.0;
        } else if offset != 0.0 {
            let delta = wheel.delta[axis];
            wheel.delta[axis] = if wheel.discrete { 0.0 } else {
                (delta - offset / scale[axis]).clamp(delta.min(0.0), delta.max(0.0))
            };
        }
    }
    surfaces
}

/// Commit the document location and its painted geometry together. The
/// original response stays in the child navigation cache.
pub(crate) fn repaint_fragments(
    state: &mut FrameState,
    mut committed: impl FnMut(NodeId, Arc<()>, crate::child_history::Commit),
) -> Option<(ImageSurface, Option<ImageSurface>)> {
    let pending = state.take_fragments();
    if pending.is_empty() {
        return None;
    }
    let metrics = PangoMetrics::new();
    let mut painted = None;
    for (node, crate::frames::PendingFragment { token, url, update }) in pending {
        if !state.child_document_is_current(node, &token) {
            continue;
        }
        let traversal = matches!(update, crate::child_history::Update::Traverse(_));
        let destination = match update {
            crate::child_history::Update::Traverse(index) => state.history.entry_at(node, index),
            _ => None,
        };
        let restored_regions = destination.and_then(crate::child_history::Entry::restored_regions);
        let restored_offset = destination.and_then(|entry| {
            if entry.scroll_restoration == donnatella_js::HistoryScrollRestoration::Manual {
                state.child(node).map(|frame| frame.offset)
            } else {
                entry.restored_viewport()
            }
        });
        let Some((document, paint, update_fragment_target)) = state.child(node).and_then(|frame| {
            let old = frame.document.url.as_deref().and_then(|url| url.split_once('#').map(|(_, hash)| hash));
            let new = url.split_once('#').map(|(_, hash)| hash);
            let update_fragment_target = !traversal || old != new;
            let (document, paint) = frame.paint_history_url(
                url.clone(), update_fragment_target, restored_offset, restored_regions.as_deref(), &metrics,
            )?;
            Some((document, paint, update_fragment_target))
        }) else {
            continue;
        };
        let scene = state.scene.as_ref()?;
        match scene.render_with_child_update(&state.content, &metrics, Some((node, &paint))) {
            Ok(surfaces) => {
                state.save_presented_scroll(node);
                state.install_fragment(node, document, paint);
                state.history.commit_fragment(node, url.clone(), update);
                let change = crate::child_history::Commit {
                    url, position: state.history.position(node), traversal,
                    new_document: false, update_fragment_target, restored_regions,
                };
                committed(node, token, change);
                painted = Some(surfaces);
            }
            Err(error) => eprintln!("[donnatella] child fragment paint error: {error}"),
        }
    }
    painted
}

pub(crate) fn restore(
    frame: &mut FrameContent,
    offsets: &Offsets,
    metrics: &PangoMetrics,
) {
    if frame.paint.viewport_scroll_requested {
        return;
    }
    let Some((url, token, offset)) = offsets.get(&frame.slot.node) else { return };
    if *url == frame.document.url || Arc::ptr_eq(token, &frame.document_token) {
        move_to(frame, *offset, metrics);
    }
}

fn wheel_scale(frame: &FrameContent) -> [f64; 2] {
    let [_, _, width, height] = frame.slot.bounds;
    [f64::from(frame.image.width) / width, f64::from(frame.image.height) / height]
}

fn destination(frame: &FrameContent, motion: Motion) -> Option<[f64; 2]> {
    let [_, _, width, height] = frame.slot.bounds;
    if !frame.scrolling || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let motion = match motion {
        Motion::By([dx, dy]) if dx.is_finite() && dy.is_finite() => {
            let [sx, sy] = wheel_scale(frame);
            Motion::By([dx * sx, dy * sy])
        }
        Motion::By(_) => return None,
        motion => motion,
    };
    let target = frame.paint.constrain(motion.target(frame.offset, [f64::from(frame.image.width), f64::from(frame.image.height)]));
    (target != frame.offset).then_some(target)
}

fn move_to(frame: &mut FrameContent, target: [f64; 2], metrics: &PangoMetrics) -> bool {
    if !frame.scrolling { return false; }
    let target = frame.paint.constrain(target);
    if target == frame.offset { return false; }
    let Some(image) = frame.paint.render(&frame.tree, target, metrics) else { return false };
    frame.image = image;
    frame.offset = target;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{embedded, frames};

    #[test]
    fn nested_blink_phases_compose_after_scrolling_and_fragment_relayout() {
        let child = embedded::render_embedded_document(
            r#"<!doctype html><style>html,body{margin:0}iframe{display:block;border:0}</style>
                <div style="height:60px"></div>
                <iframe id="target" width="80" height="40" srcdoc="
                    <!doctype html><body style='margin:0'>
                    <blink style='display:block;height:20px;background:red'></blink>
                    <div style='height:20px;background:lime'></div>
                "></iframe><div style="height:60px"></div>"#,
            "https://example.test/frame", "text/html", 80, 40, &|_| None,
        ).unwrap();
        let slot = frames::FrameSlot {
            node: 1, name: None, src: None, bounds: [0.0, 0.0, 80.0, 40.0],
        };
        let mut frame = child.into_frame(slot);
        let scene = Scene { width: 80, height: 40, page: None, dividers: Vec::new() };
        let metrics = PangoMetrics::new();
        let pixel = |surface: &mut ImageSurface, y: usize| -> [u8; 4] {
            let start = y * surface.stride() as usize + 40 * 4;
            surface.data().unwrap()[start..start + 4].try_into().unwrap()
        };
        let assert_phases = |(mut visible, hidden): (ImageSurface, Option<ImageSurface>)| {
            let mut hidden = hidden.unwrap();
            assert_eq!(pixel(&mut visible, 10), [0, 0, 255, 255]);
            assert_eq!(pixel(&mut hidden, 10), [255; 4]);
            assert_eq!(pixel(&mut visible, 30), [0, 255, 0, 255]);
            assert_eq!(pixel(&mut hidden, 30), [0, 255, 0, 255]);
        };

        let (_, fragment_paint) = frame.paint_fragment("https://example.test/frame#target".into(), &metrics).unwrap();
        assert_phases(scene.render_with_child_update(
            std::slice::from_ref(&frame), &metrics, Some((1, &fragment_paint)),
        ).unwrap());
        assert!(move_to(&mut frame, [0.0, 60.0], &metrics));
        assert_phases(scene.render(&[frame], &metrics).unwrap());
    }

    #[test]
    fn wheel_moves_pixels_and_hits_together_within_the_child_viewport() {
        let child = embedded::render_embedded_document(
            "<!doctype html><style>html,body{margin:0}div,a{display:block;width:160px;height:60px}div{background:red}a{background:lime}</style><div></div><a href='/next'>next</a>",
            "https://example.test/frame", "text/html", 80, 40, &|_| None,
        ).unwrap();
        let slot = frames::FrameSlot { node: 1, name: None, src: None, bounds: [20.0, 30.0, 160.0, 80.0] };
        let mut frame = child.into_frame(slot.clone());
        let mut state = frames::FrameState::default();
        state.slots.push(slot);
        let pixel = |image: &Image, x: usize, y: usize| -> [u8; 4] {
            let start = (y * image.width as usize + x) * 4;
            image.rgba[start..start + 4].try_into().unwrap()
        };

        assert_eq!(pixel(&frame.image, 40, 20), [255, 0, 0, 255]);
        assert!(destination(&frame, Motion::By([-20.0, -20.0])).is_none());
        assert_eq!(destination(&frame, Motion::Page(1.0)), Some([0.0, 40.0]));
        assert_eq!(destination(&frame, Motion::End), Some([0.0, 80.0]));
        assert_eq!(destination(&frame, Motion::By([40.0, 0.0])), Some([20.0, 0.0]));
        let target = destination(&frame, Motion::By([400.0, 400.0])).unwrap();
        assert_eq!(target, [80.0, 80.0]);
        let metrics = PangoMetrics::new();
        assert!(move_to(&mut frame, target, &metrics));
        assert_eq!([frame.image.width, frame.image.height], [80, 40]);
        assert_eq!(pixel(&frame.image, 40, 20), [0, 255, 0, 255]);
        assert!(destination(&frame, Motion::By([400.0, 400.0])).is_none());
        assert_eq!(destination(&frame, Motion::Start), Some([80.0, 0.0]));
        state.content.push(frame);
        assert_eq!(
            state.inline_link_at(1, 100.0, 70.0),
            Some(Some(frames::FrameLink { target: frames::Target::Frame(1), url: "https://example.test/next".into(), download: None })),
        );
        assert_eq!(state.inline_link_at(1, 100.0, 110.0), Some(None));
        assert!(move_to(&mut state.content[0], [80.0, 70.0], &metrics));
        state.scene = Some(Scene { width: 180, height: 110, dividers: Vec::new(), page: None });
        let mut smooth = WheelInput { delta: [10.0, 48.0], discrete: false };
        assert!(repaint_wheel(&mut state, 1, &mut smooth).is_some());
        assert_eq!(state.content[0].offset, [80.0, 80.0]);
        assert_eq!(smooth.delta, [10.0, 28.0], "retain both axes in the embedding viewport's scale");
        assert!(move_to(&mut state.content[0], [80.0, 70.0], &metrics));
        let mut tick = WheelInput { delta: [10.0, 48.0], discrete: true };
        assert!(repaint_wheel(&mut state, 1, &mut tick).is_some());
        assert_eq!(tick.delta, [10.0, 0.0], "a discrete tick stays in the moving viewport");
        let mut next_tick = WheelInput { delta: [0.0, 48.0], discrete: true };
        assert!(repaint_wheel(&mut state, 1, &mut next_tick).is_none());
        assert_eq!(next_tick.delta, [0.0, 48.0], "a tick at the viewport limit remains available");
        state.content[0].tree.root.props.stop_scroll_chain[1] = true;
        let mut contained = WheelInput { delta: [12.0, 48.0], discrete: true };
        assert!(repaint_wheel(&mut state, 1, &mut contained).is_none());
        assert_eq!(contained.delta, [12.0, 0.0], "the exhausted viewport contains only the y axis");

        state.content[0].scrolling = false;
        assert!(destination(&state.content[0], Motion::By([0.0, -20.0])).is_none());
        assert!(destination(&state.content[0], Motion::Start).is_none());
    }

    #[test]
    fn scrollbar_visibility_tracks_overflow_and_legacy_scrolling_modes() {
        let child = embedded::render_embedded_document(
            "<style>html,body{margin:0}div{width:160px;height:100px}</style><div></div>",
            "https://example.test/frame", "text/html", 80, 40, &|_| None,
        )
        .unwrap();
        let slot = frames::FrameSlot {
            node: 1,
            name: None,
            src: None,
            bounds: [20.0, 30.0, 160.0, 80.0],
        };
        let frame = child.into_frame(slot.clone());
        let bars = scrollbar_geometries(&frame);
        assert_eq!(bars.len(), 2, "auto shows only overflowing axes");

        let vertical = bars.iter().find(|bar| bar.axis == ScrollbarAxis::Vertical).unwrap();
        let mut state = FrameState::default();
        state.generation = 3;
        state.presented = 3;
        state.slots.push(slot);
        state.content.push(frame);
        let hit = scrollbar_hit(
            &state,
            None,
            vertical.thumb.0 + vertical.thumb.2 / 2.0,
            vertical.thumb.1 + vertical.thumb.3 / 2.0,
        )
        .unwrap();
        assert!(matches!(hit.part, ScrollbarPart::Thumb { .. }));
        let dragged = dragged_offset(
            &state.content[0],
            ScrollbarAxis::Vertical,
            2.0,
            vertical.track.0 + vertical.track.2 / 2.0,
            vertical.track.1 + vertical.track.3,
        );
        assert!(dragged[1] > 0.0);
        let horizontal = bars
            .iter()
            .find(|bar| bar.axis == ScrollbarAxis::Horizontal)
            .unwrap();
        let dragged = dragged_offset(
            &state.content[0],
            ScrollbarAxis::Horizontal,
            2.0,
            horizontal.track.0 + horizontal.track.2,
            horizontal.track.1 + horizontal.track.3 / 2.0,
        );
        assert!(dragged[0] > 0.0);

        let no_overflow = embedded::render_embedded_document(
            "<p>short</p>", "https://example.test/frame", "text/html", 80, 40, &|_| None,
        )
        .unwrap()
        .into_frame(frames::FrameSlot {
            node: 2,
            name: None,
            src: None,
            bounds: [20.0, 30.0, 160.0, 80.0],
        });
        let mut always = no_overflow;
        always.scrollbars_always = true;
        assert_eq!(scrollbar_geometries(&always).len(), 2, "scrolling=yes keeps both bars visible");
        always.scrolling = false;
        assert!(scrollbar_geometries(&always).is_empty(), "scrolling=no hides bars");
    }
}
