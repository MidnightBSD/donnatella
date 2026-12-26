use crate::{Document, NodeId};

impl Document {
    /// The canvas bitmap dimensions, independent of its CSS display size.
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
}
