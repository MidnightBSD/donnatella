//! Accessibility proxies for gauges in presented child documents.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use donnatella_dom::{Document, NodeId};
use donnatella_layout::{BoxKind, BoxNode, BoxTree, Visibility};
use gtk4::accessible::Property;
use gtk4::{AccessibleRole, prelude::*};

use crate::accessibility::{Bounds, aria_hidden, aria_name, clean_text};
use crate::embedded::EmbeddedDocument;
use crate::frames::FrameState;
use crate::gauge_accessibility::{Gauge, GaugeWidget, reconcile_gauges};

pub(crate) struct GaugeDocument {
    token: Arc<()>,
    name: String,
    bounds: Bounds,
    gauges: Vec<Gauge>,
    children: Vec<GaugeDocument>,
}

#[derive(Clone, Copy)]
struct Viewport {
    // Placement includes any portion clipped by another scrollport.
    placement: Bounds,
    clip: Bounds,
    offset: [f64; 2],
    size: [u32; 2],
}

impl Viewport {
    fn project(self, bounds: Bounds) -> Bounds {
        let sx = self.placement.width / f64::from(self.size[0]);
        let sy = self.placement.height / f64::from(self.size[1]);
        Bounds {
            x: self.placement.x + (bounds.x - self.offset[0]) * sx,
            y: self.placement.y + (bounds.y - self.offset[1]) * sy,
            width: bounds.width * sx,
            height: bounds.height * sy,
        }
    }

    fn local_clip(self) -> Bounds {
        let sx = f64::from(self.size[0]) / self.placement.width;
        let sy = f64::from(self.size[1]) / self.placement.height;
        Bounds {
            x: self.offset[0] + (self.clip.x - self.placement.x) * sx,
            y: self.offset[1] + (self.clip.y - self.placement.y) * sy,
            width: self.clip.width * sx,
            height: self.clip.height * sy,
        }
    }
}

fn visit_visible_boxes(
    node: &BoxNode,
    clip: Bounds,
    visit: &mut impl FnMut(&BoxNode, Bounds) -> bool,
) {
    if node.table_cell_fully_collapsed {
        return;
    }
    let bounds = Bounds::from(node);
    if node.props.visibility == Visibility::Visible {
        if let Some(visible) = clip.intersection(bounds) {
            if !visit(node, visible) {
                return;
            }
        }
    }
    let [clip_x, clip_y] = node.overflow_clip_axes();
    let Some(clip) = clip.clip_axes(bounds, [clip_x, clip_y]) else {
        return;
    };
    for child in &node.children {
        visit_visible_boxes(child, clip, visit);
    }
}

fn owner_visible(parent: &Document, id: NodeId) -> bool {
    parent.is_connected(id) && !aria_hidden(parent, id) && parent.dialog_allows_interaction(id)
}

fn collect_document(
    parent: &Document,
    owner: NodeId,
    doc: &Document,
    tree: &BoxTree,
    nested: &HashMap<NodeId, EmbeddedDocument>,
    token: &Arc<()>,
    viewport: Viewport,
) -> Option<GaugeDocument> {
    if viewport.size.contains(&0)
        || viewport.placement.width <= 0.0
        || viewport.placement.height <= 0.0
    {
        return None;
    }
    let mut gauges = Vec::new();
    let mut children = Vec::new();
    let mut gauge_nodes = HashSet::new();
    let mut child_nodes = HashSet::new();
    visit_visible_boxes(&tree.root, viewport.local_clip(), &mut |node, bounds| {
        let Some(id) = node.element else { return true };
        let visible = viewport.project(bounds);
        if !gauge_nodes.contains(&id) {
            if let Some(gauge) = Gauge::new(doc, id, visible) {
                gauge_nodes.insert(id);
                gauges.push(gauge);
                return false;
            }
        }
        if node.kind == BoxKind::Replaced && child_nodes.insert(id) && owner_visible(doc, id) {
            if let Some(child) = nested.get(&id) {
                if let Some(model) = collect_document(
                    doc,
                    id,
                    &child.document,
                    &child.tree,
                    &child.nested,
                    &child.document_token,
                    Viewport {
                        placement: viewport.project(node.into()),
                        clip: visible,
                        offset: child.viewport_offset(),
                        size: [child.image.width, child.image.height],
                    },
                ) {
                    children.push(model);
                }
            }
        }
        true
    });
    if gauges.is_empty() && children.is_empty() {
        return None;
    }
    let title = clean_text(&doc.document_title());
    let name = if title.is_empty() {
        aria_name(parent, owner)
            .or_else(|| parent.get_attribute(owner, "title").map(clean_text))
            .unwrap_or_default()
    } else {
        title
    };
    Some(GaugeDocument {
        token: token.clone(),
        name,
        bounds: viewport.clip,
        gauges,
        children,
    })
}

pub(crate) fn documents(parent: &Document, state: &FrameState) -> Vec<GaugeDocument> {
    let Some(scene) = &state.scene else {
        return Vec::new();
    };
    if state.presented != state.generation {
        return Vec::new();
    }
    let page = Bounds {
        x: 0.,
        y: 0.,
        width: f64::from(scene.width),
        height: f64::from(scene.height),
    };
    let mut frames: HashMap<_, _> = state
        .content
        .iter()
        .filter(|frame| state.child_was_presented(frame))
        .map(|frame| (frame.slot.node, frame))
        .collect();
    if frames.is_empty() {
        return Vec::new();
    }
    let mut output = Vec::new();
    let mut collect = |id, clip: Bounds| {
        let Some(frame) = frames.remove(&id) else {
            return;
        };
        if !owner_visible(parent, id) {
            return;
        }
        let placement = Bounds::from(frame.slot.bounds);
        let Some(clip) = clip.intersection(placement) else {
            return;
        };
        if let Some(model) = collect_document(
            parent,
            id,
            &frame.document,
            &frame.tree,
            &frame.nested,
            &frame.document_token,
            Viewport {
                placement,
                clip,
                offset: frame.offset,
                size: [frame.image.width, frame.image.height],
            },
        ) {
            output.push(model);
        }
    };
    if let Some(painted) = &scene.page {
        visit_visible_boxes(&painted.tree.root, page, &mut |node, bounds| {
            if let Some(id) = node.element.filter(|_| node.kind == BoxKind::Replaced) {
                collect(id, bounds);
            }
            true
        });
    } else {
        for frame in &state.content {
            collect(frame.slot.node, page);
        }
    }
    output
}

pub(crate) struct GaugeDocumentWidget {
    widget: gtk4::Fixed,
    token: Arc<()>,
    name: String,
    bounds: Bounds,
    gauges: Vec<GaugeWidget>,
    children: Vec<Self>,
}

impl GaugeDocumentWidget {
    fn new(model: &GaugeDocument) -> Self {
        let widget = gtk4::Fixed::builder()
            .accessible_role(AccessibleRole::Document)
            .focusable(false)
            .can_target(false)
            .build();
        widget.update_property(&[Property::Label(&model.name)]);
        Self {
            widget,
            token: model.token.clone(),
            name: model.name.clone(),
            bounds: model.bounds,
            gauges: Vec::new(),
            children: Vec::new(),
        }
    }

    fn update(&mut self, model: GaugeDocument) -> bool {
        if self.name != model.name {
            self.widget.update_property(&[Property::Label(&model.name)]);
            self.name = model.name;
        }
        let changed = self.bounds != model.bounds;
        self.bounds = model.bounds;
        let gauges_changed = reconcile_gauges(&self.widget, &mut self.gauges, model.gauges);
        let children_changed =
            reconcile_documents(&self.widget, &mut self.children, model.children);
        changed || gauges_changed || children_changed
    }

    pub(crate) fn allocate(&self, origin: [f64; 2]) {
        self.bounds.allocate(&self.widget, origin);
        let origin = [self.bounds.x, self.bounds.y];
        for gauge in &self.gauges {
            gauge.allocate(origin);
        }
        for child in &self.children {
            child.allocate(origin);
        }
    }

    pub(crate) fn unparent(self) {
        self.widget.unparent();
    }
}

pub(crate) fn reconcile_documents(
    parent: &impl IsA<gtk4::Widget>,
    widgets: &mut Vec<GaugeDocumentWidget>,
    models: Vec<GaugeDocument>,
) -> bool {
    let reordered = !widgets
        .iter()
        .map(|widget| Arc::as_ptr(&widget.token))
        .eq(models.iter().map(|model| Arc::as_ptr(&model.token)));
    let mut old: HashMap<_, _> = std::mem::take(widgets)
        .into_iter()
        .map(|widget| (Arc::as_ptr(&widget.token), widget))
        .collect();
    let mut changed = reordered;
    for model in models {
        let mut widget = old
            .remove(&Arc::as_ptr(&model.token))
            .unwrap_or_else(|| GaugeDocumentWidget::new(&model));
        if reordered {
            widget.widget.insert_before(parent, None::<&gtk4::Widget>);
        }
        changed |= widget.update(model);
        widgets.push(widget);
    }
    for widget in old.into_values() {
        widget.unparent();
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embedded::render_embedded_document;
    use crate::frame_scroll::Scene;
    use crate::frames::FrameSlot;

    #[test]
    fn presented_gauges_follow_child_scroll_and_hide_with_the_host() {
        let mut parent = donnatella_html::parse("<iframe title='Frame status'></iframe>");
        let owner = parent
            .document_order()
            .into_iter()
            .find(|&node| parent.element_name(node) == Some("iframe"))
            .unwrap();
        let source = concat!(
            "<!doctype html><body style='margin:0'>",
            "<progress aria-label='First' value='1'></progress>",
            "<div style='height:220px'></div>",
            "<meter aria-label='Last' value='0.5'></meter>",
        );
        let child = render_embedded_document(
            source,
            "https://example.test/child",
            "text/html",
            160,
            100,
            &|_| None,
        )
        .unwrap();
        let frame = child.into_frame(FrameSlot {
            node: owner,
            name: None,
            src: None,
            bounds: [30., 20., 160., 100.],
        });
        let mut state = FrameState::default();
        state.generation = 1;
        state.content.push(frame);
        state.scene = Some(Scene {
            width: 130,
            height: 120,
            page: None,
            dividers: Vec::new(),
        });
        assert!(documents(&parent, &state).is_empty());

        state.present(1);
        let initial = documents(&parent, &state);
        let [first] = initial.as_slice() else {
            panic!("expected a single presented child");
        };
        assert_eq!(first.name, "Frame status");
        assert_eq!(first.bounds, [30., 20., 100., 100.].into());
        let [gauge] = first.gauges.as_slice() else {
            panic!("expected only the first gauge");
        };
        assert_eq!(gauge.bounds.intersection(first.bounds), Some(gauge.bounds));

        state.content[0].offset = [0., 170.];
        let scrolled = documents(&parent, &state);
        let [last] = scrolled.as_slice() else {
            panic!("expected the scrolled child");
        };
        assert!(Arc::ptr_eq(&first.token, &last.token));
        let [gauge] = last.gauges.as_slice() else {
            panic!("expected only the last gauge");
        };
        assert_ne!(gauge.node, first.gauges[0].node);
        assert_eq!(gauge.bounds.intersection(last.bounds), Some(gauge.bounds));

        parent.set_attribute(owner, "aria-hidden", "true");
        assert!(documents(&parent, &state).is_empty());
    }
}
