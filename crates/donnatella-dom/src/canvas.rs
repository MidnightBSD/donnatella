use crate::{Document, NodeId};

impl Document {
    /// The dimensions reflected by the width and height attributes.
    pub fn canvas_dimensions(&self, node: NodeId) -> (u32, u32) {
        let dimension = |name, fallback| {
            let Some(value) = self.get_attribute(node, name) else {
                return fallback;
            };
            let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
            let value = value.strip_prefix('+').unwrap_or(value);
            let end = value.bytes().take_while(u8::is_ascii_digit).count();
            value[..end].parse().unwrap_or(fallback)
        };
        (dimension("width", 300), dimension("height", 150))
    }

    /// The current bitmap dimensions, including a published offscreen frame.
    pub fn canvas_bitmap_dimensions(&self, node: NodeId) -> (u32, u32) {
        self.canvas_placeholder_sizes
            .get(&node)
            .copied()
            .unwrap_or_else(|| self.canvas_dimensions(node))
    }

    pub fn is_canvas_placeholder(&self, node: NodeId) -> bool {
        self.canvas_placeholder_sizes.contains_key(&node)
    }

    pub fn set_canvas_placeholder_size(&mut self, node: NodeId, size: (u32, u32)) {
        self.canvas_placeholder_sizes.insert(node, size);
    }

    pub fn take_canvas_placeholder_size(&mut self, node: NodeId) -> Option<(u32, u32)> {
        self.canvas_placeholder_sizes.remove(&node)
    }
}
