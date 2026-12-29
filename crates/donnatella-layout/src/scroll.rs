//! Scroll ranges and viewport-relative descendant geometry.

use std::collections::HashMap;

use donnatella_dom::NodeId;

use crate::{BoxKind, BoxNode, BoxTree, Display, box_tree::Position, layout::translate};

#[derive(Clone, Copy, Debug)]
pub struct Scrollport {
    pub offset: [f64; 2],
    pub maximum: [f64; 2],
    pub user_axes: [bool; 2],
    pub stop_scroll_chain: [bool; 2],
}

impl Scrollport {
    /// Consume the supported part of a wheel delta, leaving the remainder for ancestors.
    pub fn wheel_target(self, offset: [f64; 2], delta: &mut [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|axis| {
            let target = if self.user_axes[axis] {
                (offset[axis] + delta[axis]).clamp(0.0, self.maximum[axis])
            } else {
                offset[axis]
            };
            if self.stop_scroll_chain[axis] {
                delta[axis] = 0.0;
            } else {
                delta[axis] -= target - offset[axis];
            }
            target
        })
    }
}

fn translate_scroll_contents(b: &mut BoxNode, offset: [f64; 2]) {
    let fieldset = b.fieldset_content_viewport().is_some();
    for child in &mut b.children {
        if !fieldset || !child.rendered_legend {
            translate(child, -offset[0], -offset[1]);
        }
    }
}

/// Shift a fieldset scrollport in an already scrolled tree for synchronous hit testing.
pub fn shift_fieldset_scrollport(tree: &mut BoxTree, node: NodeId, delta: [f64; 2]) {
    fn shift(b: &mut BoxNode, node: NodeId, delta: [f64; 2]) -> bool {
        if b.element == Some(node) && b.fieldset_content_viewport().is_some() {
            translate_scroll_contents(b, delta);
            return true;
        }
        b.children.iter_mut().any(|child| shift(child, node, delta))
    }

    shift(&mut tree.root, node, delta);
}

/// Apply document-local scroll offsets to a freshly laid out tree. The
/// scrollport itself stays in place. Clip edges limit the overflow exposed
/// to ancestor scrollports.
pub fn apply_scroll_offsets(
    tree: &mut BoxTree,
    requested: &HashMap<NodeId, [f64; 2]>,
) -> HashMap<NodeId, Scrollport> {
    fn trailing_edge(b: &BoxNode) -> [f64; 2] {
        [b.x + b.width, b.y + b.height]
    }

    fn max_in_flow_edge(current: [f64; 2], child: &BoxNode) -> [f64; 2] {
        if matches!(child.props.position, Position::Absolute | Position::Fixed) {
            return current;
        }
        let edge = trailing_edge(child);
        std::array::from_fn(|axis| current[axis].max(edge[axis]))
    }

    fn apply(
        b: &mut BoxNode,
        requested: &HashMap<NodeId, [f64; 2]>,
        ports: &mut HashMap<NodeId, Scrollport>,
        root_font_size: f64,
    ) -> [f64; 2] {
        let edge = trailing_edge(b);
        if b.table_cell_fully_collapsed {
            return [f64::NEG_INFINITY; 2];
        }
        let mut extent = [f64::NEG_INFINITY; 2];
        if let Some(marker) = &b.outside_marker {
            extent[0] = extent[0].max(marker.x + marker.width);
            extent[1] = extent[1].max(marker.y + marker.height);
        }
        let content_viewport = b.fieldset_content_viewport();
        let end_padding = b.fieldset.as_ref().map_or([0.0; 2], |fieldset| fieldset.content_end_padding);
        let formatted_content = matches!(b.props.display, Display::Flex | Display::InlineFlex
            | Display::Grid | Display::InlineGrid);
        let mut legend_extent = [f64::NEG_INFINITY; 2];
        let scroll_axes = b.props.overflow.map(|mode| mode.programmatically_scrollable());
        for child in &mut b.children {
            let size = apply(child, requested, ports, root_font_size);
            if content_viewport.is_some() && child.rendered_legend {
                legend_extent = size;
                continue;
            }
            if content_viewport.is_some() {
                // A flex/grid fieldset keeps its items one level below the
                // outer padding. Positioned overflow does not add padding.
                let child_edge = if formatted_content {
                    child.children.iter().fold(trailing_edge(child), max_in_flow_edge)
                } else {
                    max_in_flow_edge([f64::NEG_INFINITY; 2], child)
                };
                for axis in 0..2 {
                    if scroll_axes[axis] {
                        extent[axis] = extent[axis].max(child_edge[axis] + end_padding[axis]);
                    }
                }
            }
            for axis in 0..2 {
                extent[axis] = extent[axis].max(size[axis]);
            }
        }
        if matches!(
            b.kind,
            BoxKind::Block | BoxKind::InlineBlock | BoxKind::TableCell
        ) {
            if let Some(id) = b.element.or_else(|| b.select_picker_owner()) {
                let maximum = std::array::from_fn(|axis| {
                    if scroll_axes[axis] {
                        let border = b.props.border_width[if axis == 0 { 1 } else { 2 }]
                            .to_px(b.props.font.size_px, root_font_size, None).max(0.0);
                        // The scrollport stops at the padding edge inside its own border.
                        let end = content_viewport.map_or(edge[axis] - border, |rect| rect[axis] + rect[axis + 2]);
                        (extent[axis] - end).max(0.0)
                    } else {
                        0.0
                    }
                });
                let stop_scroll_chain = std::array::from_fn(|axis| scroll_axes[axis] && b.props.stop_scroll_chain[axis]);
                if maximum.iter().any(|&limit| limit > 0.0) || stop_scroll_chain.contains(&true) {
                    let raw = requested.get(&id).copied().unwrap_or_default();
                    let offset = std::array::from_fn(|axis| raw[axis].clamp(0.0, maximum[axis]));
                    if offset != [0.0; 2] {
                        translate_scroll_contents(b, offset);
                    }
                    ports.insert(
                        id,
                        Scrollport {
                            offset,
                            maximum,
                            user_axes: b.props.overflow.map(|mode| mode.user_scrollable()),
                            stop_scroll_chain,
                        },
                    );
                }
            }
        }
        let clip = if b.paint_containment_insets.is_some() { [true; 2] } else { b.overflow_clip_axes() };
        std::array::from_fn(|axis| {
            let inner_extent = if clip[axis] { edge[axis] } else { extent[axis].max(edge[axis]) };
            inner_extent.max(legend_extent[axis])
        })
    }

    let mut ports = HashMap::new();
    let root_font_size = tree.root.props.font.size_px;
    apply(&mut tree.root, requested, &mut ports, root_font_size);
    ports
}
