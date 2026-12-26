//! Repaint retained frame viewports after wheel input without reloading documents.

use std::collections::HashMap;
use std::sync::Arc;

use donnatella_dom::NodeId;
use donnatella_layout::BoxTree;
use donnatella_render::{Image, ImageResources, MarkerImages, PangoMetrics};
use gtk4::cairo::{self, ImageSurface};

use crate::frames::{FrameContent, FrameState};

pub(crate) type Offsets = HashMap<NodeId, (Option<String>, [f64; 2])>;
pub(crate) type Rect = (f64, f64, f64, f64);

pub(crate) struct Scene {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) page: Option<PagePaint>,
}

pub(crate) struct PagePaint {
    pub(crate) tree: Arc<BoxTree>,
    pub(crate) blink: Option<BoxTree>,
    pub(crate) images: HashMap<NodeId, Image>,
    pub(crate) markers: MarkerImages,
    pub(crate) posters: HashMap<NodeId, Image>,
    pub(crate) focus: Vec<Rect>,
    pub(crate) blink_focus: Vec<Rect>,
}

impl Scene {
    pub(crate) fn render(
        &self,
        children: &[FrameContent],
        metrics: &PangoMetrics,
    ) -> Result<(ImageSurface, Option<ImageSurface>), cairo::Error> {
        if let Some(page) = &self.page {
            let mut images = page.images.clone();
            images.extend(children.iter().map(|child| (child.slot.node, child.image.clone())));
            let paint = |tree: &BoxTree, focus: &[Rect]| -> Result<_, cairo::Error> {
                let resources = ImageResources {
                    elements: &images, markers: &page.markers, posters: &page.posters,
                };
                let surface = donnatella_render::render_to_surface_with_resources(
                    self.width, self.height, tree, resources, metrics,
                )?;
                for &bounds in focus {
                    crate::image_map::paint_focus(&surface, bounds)?;
                }
                Ok(surface)
            };
            let visible = paint(&page.tree, &page.focus)?;
            let hidden = page.blink.as_ref().and_then(|tree| match paint(tree, &page.blink_focus) {
                Ok(surface) => Some(surface),
                Err(error) => {
                    eprintln!("[donnatella] blink render error: {error}");
                    None
                }
            });
            return Ok((visible, hidden));
        }

        let surface = ImageSurface::create(cairo::Format::ARgb32, self.width, self.height)?;
        let cr = cairo::Context::new(&surface)?;
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint()?;
        for child in children {
            let [x, y, width, height] = child.slot.bounds;
            donnatella_render::paint_image(&cr, &child.image, x, y, width, height);
        }
        Ok((surface, None))
    }
}

/// Repaint the selected frame and its parent page as one transaction so hit
/// testing always uses the offset of the displayed child image.
pub(crate) fn repaint(
    state: &mut FrameState,
    hit: Option<NodeId>,
    x: f64,
    y: f64,
    delta: [f64; 2],
) -> Option<(ImageSurface, Option<ImageSurface>)> {
    if state.presented != state.generation {
        return None;
    }
    let scene = state.scene.as_ref()?;
    let index = state.content.iter().position(|frame| {
        hit.is_none_or(|node| frame.slot.node == node) && frame.contains(x, y)
    })?;
    let frame = &mut state.content[index];
    let target = destination(frame, delta)?;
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

pub(crate) fn restore(
    frame: &mut FrameContent,
    offsets: &Offsets,
    metrics: &PangoMetrics,
) {
    let Some((url, offset)) = offsets.get(&frame.slot.node) else { return };
    if *url == frame.document.url {
        move_to(frame, *offset, metrics);
    }
}

fn destination(frame: &FrameContent, delta: [f64; 2]) -> Option<[f64; 2]> {
    if !frame.scrolling || delta.iter().any(|axis| !axis.is_finite()) {
        return None;
    }
    let [_, _, width, height] = frame.slot.bounds;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let target = frame.paint.constrain([
        frame.offset[0] + delta[0] * f64::from(frame.image.width) / width,
        frame.offset[1] + delta[1] * f64::from(frame.image.height) / height,
    ]);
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
        assert!(destination(&frame, [-20.0, -20.0]).is_none());
        let target = destination(&frame, [400.0, 400.0]).unwrap();
        assert_eq!(target, [80.0, 80.0]);
        let metrics = PangoMetrics::new();
        assert!(move_to(&mut frame, target, &metrics));
        assert_eq!([frame.image.width, frame.image.height], [80, 40]);
        assert_eq!(pixel(&frame.image, 40, 20), [0, 255, 0, 255]);
        assert!(destination(&frame, [400.0, 400.0]).is_none());
        state.content.push(frame);
        assert_eq!(
            state.inline_link_at(1, 100.0, 70.0),
            Some(Some((frames::Target::Frame(1), "https://example.test/next".into()))),
        );
        assert_eq!(state.inline_link_at(1, 100.0, 110.0), Some(None));
        state.content[0].scrolling = false;
        assert!(destination(&state.content[0], [0.0, -20.0]).is_none());
    }
}
