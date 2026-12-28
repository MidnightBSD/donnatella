//! Scroll positions within the top-level document's CSS scroll regions.

use std::collections::HashMap;

use donnatella_dom::{Document, Namespace, NodeId};

use crate::form_state::{NodePath, node_path, path_to_node};

pub(crate) struct ScrollRegions {
    navigation: u64,
    regions: Vec<Region>,
}

struct Region {
    node: NodeId,
    path: NodePath,
    name: String,
    namespace: Namespace,
    id: Option<String>,
    offset: [f64; 2],
}

impl ScrollRegions {
    pub(crate) fn capture(
        navigation: u64,
        doc: &Document,
        offsets: impl IntoIterator<Item = (NodeId, [f64; 2])>,
    ) -> Self {
        let regions = offsets
            .into_iter()
            .filter_map(|(node, offset)| {
                let name = doc.element_name(node)?;
                let namespace = doc.element_namespace(node)?;
                if !doc.is_connected(node)
                    || (namespace == &Namespace::Html
                        && matches!(name, "iframe" | "frame" | "object" | "embed"))
                {
                    return None;
                }
                Some(Region {
                    node,
                    path: node_path(doc, node),
                    name: name.to_owned(),
                    namespace: namespace.clone(),
                    id: doc
                        .content_attribute(node, "id")
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned),
                    offset,
                })
            })
            .collect();
        Self {
            navigation,
            regions,
        }
    }

    pub(crate) fn resolve(&self, navigation: u64, doc: &Document) -> HashMap<NodeId, [f64; 2]> {
        self.regions
            .iter()
            .filter_map(|region| {
                let node = if navigation == self.navigation {
                    // A detached node can be replaced at the identical DOM path.
                    doc.is_connected(region.node).then_some(region.node)
                } else {
                    let matches = |&node: &NodeId| {
                        doc.element_name(node) == Some(region.name.as_str())
                            && doc.element_namespace(node) == Some(&region.namespace)
                            && doc
                                .content_attribute(node, "id")
                                .filter(|id| !id.is_empty())
                                == region.id.as_deref()
                    };
                    path_to_node(doc, &region.path).filter(matches).or_else(|| {
                        region
                            .id
                            .as_deref()
                            .and_then(|id| doc.get_element_by_id(id))
                            .filter(matches)
                    })
                }?;
                Some((node, region.offset))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_live_identity_and_reloaded_regions_without_crossing_embeds() {
        let mut doc = donnatella_html::parse(
            "<div id=target></div><iframe id=child></iframe><section></section>",
        );
        let target = doc.get_element_by_id("target").unwrap();
        let child = doc.get_element_by_id("child").unwrap();
        let section = doc.get_elements_by_tag_name("section")[0];
        let saved = ScrollRegions::capture(
            1,
            &doc,
            [(target, [30., 40.]), (child, [8., 9.]), (section, [0., 0.])],
        );
        doc.remove_child(doc.parent(target).unwrap(), target);
        assert_eq!(saved.resolve(1, &doc), HashMap::from([(section, [0., 0.])]));
        let reordered = donnatella_html::parse(
            "<aside id=target></aside><div></div><section></section><div id=target></div>",
        );
        let zero = reordered.get_elements_by_tag_name("section")[0];
        assert_eq!(
            saved.resolve(2, &reordered),
            HashMap::from([(zero, [0., 0.])])
        );
        let reordered = donnatella_html::parse(
            "<aside></aside><div></div><section></section><div id=target></div>",
        );
        let restored = reordered.get_element_by_id("target").unwrap();
        let zero = reordered.get_elements_by_tag_name("section")[0];
        assert_eq!(
            saved.resolve(2, &reordered),
            HashMap::from([(restored, [30., 40.]), (zero, [0., 0.])])
        );
    }
}
