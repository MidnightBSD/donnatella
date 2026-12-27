//! Active formatting elements and the HTML adoption agency algorithm.

use super::{AfeEntry, TreeBuilder};
use donnatella_dom::NodeId;

impl TreeBuilder {
    pub(super) fn active_formatting_index(&self, name: &str) -> Option<usize> {
        self.afe
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, entry)| !entry.marker)
            .find_map(|(index, entry)| self.doc.is_html_element(entry.node, name).then_some(index))
    }

    pub(super) fn insert_formatting_element(&mut self, name: &str, attrs: &[(String, String)]) {
        let node = self.insert_element(name, attrs);
        let attributes = self.doc.attributes(node).unwrap_or_default();
        // Keep at most three equivalent entries after the last marker. The older
        // element stays in the DOM and on the stack, but is no longer reconstructed.
        let oldest = self
            .afe
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, entry)| !entry.marker)
            .filter(|(_, entry)| {
                if !self.doc.is_html_element(entry.node, name) {
                    return false;
                }
                let other = self.doc.attributes(entry.node).unwrap_or_default();
                attributes.len() == other.len()
                    && attributes.iter().all(|attr| other.contains(attr))
            })
            .nth(2)
            .map(|(index, _)| index);
        if let Some(index) = oldest {
            self.afe.remove(index);
        }
        self.afe.push(AfeEntry {
            node,
            marker: false,
        });
    }

    pub(super) fn adopt_misnested_formatting(&mut self, name: &str) {
        if let Some(node) = self.current_node() {
            if self.doc.is_html_element(node, name) && self.formatting_position(node).is_none() {
                self.stack.pop();
                return;
            }
        }

        for _ in 0..8 {
            let Some(formatting_index) = self.active_formatting_index(name) else {
                self.any_other_end_tag(name);
                return;
            };
            let formatting = self.afe[formatting_index].node;
            let Some(stack_index) = self.stack.iter().position(|&node| node == formatting) else {
                self.afe.remove(formatting_index);
                return;
            };
            if !self.node_in_scope(formatting) {
                return;
            }
            let furthest_block = self.stack[stack_index + 1..]
                .iter()
                .position(|&node| self.is_special(node))
                .map(|index| stack_index + 1 + index);
            let Some(block_index) = furthest_block else {
                self.stack.truncate(stack_index);
                self.afe.remove(formatting_index);
                return;
            };
            let Some(ancestor_index) = stack_index.checked_sub(1) else {
                return;
            };
            self.reparent_formatting(formatting_index, block_index, self.stack[ancestor_index]);
        }
    }

    fn reparent_formatting(
        &mut self,
        formatting_index: usize,
        block_index: usize,
        ancestor: NodeId,
    ) {
        let formatting = self.afe[formatting_index].node;
        let block = self.stack[block_index];
        let mut bookmark = formatting_index;
        let mut last_node = block;
        let mut stack_index = block_index;
        let mut count = 0;
        loop {
            stack_index -= 1;
            let node = self.stack[stack_index];
            if node == formatting {
                break;
            }
            count += 1;
            let position = self.formatting_position(node);
            if let Some(index) = position.filter(|_| count <= 3) {
                let replacement = self.doc.clone_node(node, false);
                self.afe[index].node = replacement;
                self.stack[stack_index] = replacement;
                if last_node == block {
                    bookmark = index + 1;
                }
                self.doc.append_child(replacement, last_node);
                last_node = replacement;
            } else {
                if let Some(index) = position {
                    self.remove_formatting_entry(index, &mut bookmark);
                }
                self.stack.remove(stack_index);
            }
        }

        let (parent, before) = self.insertion_location_for(ancestor);
        self.doc.insert_before(parent, last_node, before);
        let replacement = self.doc.clone_node(formatting, false);
        for child in self.doc.children(block).to_vec() {
            self.doc.append_child(replacement, child);
        }
        self.doc.append_child(block, replacement);

        let index = self
            .formatting_position(formatting)
            .expect("original formatting entry");
        self.remove_formatting_entry(index, &mut bookmark);
        self.afe.insert(
            bookmark,
            AfeEntry {
                node: replacement,
                marker: false,
            },
        );
        // The inner loop stopped at the old formatting element. Nodes are
        // ordered root-to-current, so the replacement goes after the block.
        self.stack.remove(stack_index);
        let index = self
            .stack
            .iter()
            .position(|&node| node == block)
            .expect("furthest block");
        self.stack.insert(index + 1, replacement);
    }

    fn formatting_position(&self, node: NodeId) -> Option<usize> {
        self.afe
            .iter()
            .position(|entry| !entry.marker && entry.node == node)
    }

    fn remove_formatting_entry(&mut self, index: usize, bookmark: &mut usize) {
        self.afe.remove(index);
        if index < *bookmark {
            *bookmark -= 1;
        }
    }
}
