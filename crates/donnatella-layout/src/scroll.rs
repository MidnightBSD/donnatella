//! Scroll ranges and viewport-relative descendant geometry.

use std::collections::HashMap;

use donnatella_dom::NodeId;

use crate::{BoxKind, BoxNode, BoxTree, layout::translate};

#[derive(Clone, Copy, Debug)]
pub struct Scrollport {
    pub offset: [f64; 2],
    pub maximum: [f64; 2],
    pub user_axes: [bool; 2],
}

/// Apply document-local scroll offsets to a freshly laid out tree. The
/// scrollport itself stays in place. Clip edges limit the overflow exposed
/// to ancestor scrollports.
pub fn apply_scroll_offsets(
    tree: &mut BoxTree,
    requested: &HashMap<NodeId, [f64; 2]>,
) -> HashMap<NodeId, Scrollport> {
    fn apply(
        b: &mut BoxNode,
        requested: &HashMap<NodeId, [f64; 2]>,
        ports: &mut HashMap<NodeId, Scrollport>,
        root_font_size: f64,
    ) -> [f64; 2] {
        let edge = [b.x + b.width, b.y + b.height];
        if b.table_cell_fully_collapsed {
            return [f64::NEG_INFINITY; 2];
        }
        let mut extent = [f64::NEG_INFINITY; 2];
        if let Some(marker) = &b.outside_marker {
            extent[0] = extent[0].max(marker.x + marker.width);
            extent[1] = extent[1].max(marker.y + marker.height);
        }
        for child in &mut b.children {
            let size = apply(child, requested, ports, root_font_size);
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
                    if b.props.overflow[axis].programmatically_scrollable() {
                        let border = b.props.border_width[if axis == 0 { 1 } else { 2 }]
                            .to_px(b.props.font.size_px, root_font_size, None).max(0.0);
                        // The scrollport stops at the padding edge inside its own border.
                        (extent[axis] - (edge[axis] - border)).max(0.0)
                    } else {
                        0.0
                    }
                });
                if maximum.iter().any(|&limit| limit > 0.0) {
                    let raw = requested.get(&id).copied().unwrap_or_default();
                    let offset = std::array::from_fn(|axis| raw[axis].clamp(0.0, maximum[axis]));
                    if offset != [0.0; 2] {
                        for child in &mut b.children {
                            translate(child, -offset[0], -offset[1]);
                        }
                    }
                    ports.insert(
                        id,
                        Scrollport {
                            offset,
                            maximum,
                            user_axes: b.props.overflow.map(|mode| mode.user_scrollable()),
                        },
                    );
                }
            }
        }
        let clip = b.overflow_clip_axes();
        std::array::from_fn(|axis| {
            if clip[axis] { edge[axis] } else { extent[axis].max(edge[axis]) }
        })
    }

    let mut ports = HashMap::new();
    let root_font_size = tree.root.props.font.size_px;
    apply(&mut tree.root, requested, &mut ports, root_font_size);
    ports
}
