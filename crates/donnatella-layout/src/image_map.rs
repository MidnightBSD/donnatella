//! Image-map association and geometry shared by CSSOM and native interaction.
use std::borrow::Cow;

use crate::{BoxKind, BoxNode, Visibility};
use donnatella_dom::{Document, ImageMapLength, NodeId, parse_html_float_list, parse_legacy_image_map_lengths};

type Rect = (f64, f64, f64, f64);

/// Displayed image geometry in layout coordinates.
pub fn image_rect(node: &BoxNode) -> Rect {
    node.image_content_rect().or_else(|| node.image_button_content_rect()).map_or(
        (node.x, node.y, node.width, node.height),
        |[x, y, width, height]| (x, y, width, height),
    )
}

/// Return the region even if it has no hyperlink, for correct click targeting.
pub fn area_at(
    doc: &Document,
    image: NodeId,
    point: (f64, f64),
    rect: (f64, f64, f64, f64),
) -> Option<NodeId> {
    let map = map_for_image(doc, image)?;
    let (x, y) = (point.0 - rect.0, point.1 - rect.1);
    if rect.2 <= 0.0 || rect.3 <= 0.0 || x < 0.0 || y < 0.0 || x >= rect.2 || y >= rect.3 {
        return None;
    }
    map_regions(doc, map)
        .find(|&area| area_shape(doc, area, (rect.2, rect.3)).is_some_and(|shape| shape.contains(x, y)))
}

fn legacy_map(doc: &Document) -> bool {
    doc.legacy_html_compatibility || doc.is_xml
}

pub fn has_map(doc: &Document, image: NodeId) -> bool {
    doc.has_attribute(image, "usemap")
        && (doc.is_html_element(image, "img")
            || legacy_map(doc) && (doc.is_html_element(image, "object")
                || doc.is_input_type(image, "image") && !doc.form_control_disabled(image)))
}

/// Extract the local map name for a supported image-map reference.
pub fn map_reference_name(doc: &Document, image: NodeId) -> Option<Cow<'_, str>> {
    if !has_map(doc, image) {
        return None;
    }
    let value = doc.get_attribute(image, "usemap")?;
    if let Some(name) = value.strip_prefix('#') {
        return (!name.is_empty()).then_some(Cow::Borrowed(name));
    }
    if legacy_map(doc) && value.contains('#') {
        return doc.same_document_uri_fragment(value).map(Cow::Owned);
    }
    None
}

/// Find the map for an image in its tree. XHTML maps can use an XML ID.
pub fn map_for_image(doc: &Document, image: NodeId) -> Option<NodeId> {
    let name = map_reference_name(doc, image)?;
    let name = name.as_ref();
    doc.get_elements_by_tag_name_in_tree(doc.tree_root(image), "map")
        .into_iter()
        .find(|&map| {
            doc.is_html_element(map, "map") && (doc.get_attribute(map, "name") == Some(name)
                || doc.is_xml && doc.get_attribute(map, "id") == Some(name))
        })
}

pub fn containing_map(doc: &Document, area: NodeId) -> Option<NodeId> {
    std::iter::successors(doc.parent(area), |&node| doc.parent(node))
        .find(|&node| doc.is_html_element(node, "map"))
}

fn region_tag(doc: &Document, map: NodeId) -> &'static str {
    // HTML 4 uses the anchors in block content when the map mixes the
    // block-content and area forms.
    if legacy_map(doc)
        && doc
            .children(map)
            .iter()
            .any(|&node| doc.is_element(node) && !doc.is_html_element(node, "area"))
    {
        "a"
    } else {
        "area"
    }
}

fn map_regions(doc: &Document, map: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let tag = region_tag(doc, map);
    doc.get_elements_by_tag_name_in_tree(map, tag)
        .into_iter()
        .filter(move |&area| matches_map_region(doc, map, area, tag))
}

/// Whether the area or shaped anchor participates in this map's geometry.
pub fn is_map_region(doc: &Document, map: NodeId, area: NodeId) -> bool {
    matches_map_region(doc, map, area, region_tag(doc, map))
}

fn matches_map_region(doc: &Document, map: NodeId, area: NodeId, tag: &str) -> bool {
    doc.is_html_element(area, tag) && containing_map(doc, area) == Some(map)
}

pub fn region_href(doc: &Document, area: NodeId) -> Option<&str> {
    if legacy_map(doc) && doc.is_html_element(area, "area") && doc.has_attribute(area, "nohref") {
        return None;
    }
    doc.get_attribute(area, "href")
}

pub fn links(doc: &Document, image: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    map_for_image(doc, image)
        .into_iter()
        .flat_map(move |map| map_regions(doc, map))
        .filter(|&area| region_href(doc, area).is_some())
}

pub fn area_href(doc: &Document, image: NodeId, area: NodeId) -> Option<&str> {
    let map = map_for_image(doc, image)?;
    if is_map_region(doc, map, area) {
        region_href(doc, area)
    } else {
        None
    }
}

pub fn image_box<'a>(doc: &Document, root: &'a BoxNode, image: NodeId) -> Option<&'a BoxNode> {
    let image_box = replaced_box(root, image)?;
    (doc.is_html_element(image, "img") || image_box.image_content_rect().is_some()
        || doc.is_input_type(image, "image") && image_box.natural_size.is_some())
        .then_some(image_box)
}

fn replaced_box(root: &BoxNode, image: NodeId) -> Option<&BoxNode> {
    if root.element == Some(image) && root.kind == BoxKind::Replaced {
        return (root.props.visibility == Visibility::Visible
            && root.width > 0.0
            && root.height > 0.0)
            .then_some(root);
    }
    root.children
        .iter()
        .find_map(|child| replaced_box(child, image))
}

pub enum AreaShape {
    Default,
    Rectangle {
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
    },
    Circle {
        x: f64,
        y: f64,
        radius: f64,
    },
    Polygon(Vec<(f64, f64)>),
}

/// Resolve a region against the displayed image content size.
pub fn area_shape(doc: &Document, area: NodeId, image_size: (f64, f64)) -> Option<AreaShape> {
    let shape = doc.content_attribute(area, "shape").unwrap_or("rect");
    let coords = doc.content_attribute(area, "coords").unwrap_or("");
    if legacy_map(doc) {
        let (width, height) = image_size;
        let circle = shape.eq_ignore_ascii_case("circle") || shape.eq_ignore_ascii_case("circ");
        let coords = parse_legacy_image_map_lengths(coords).enumerate().map(|(index, length)| {
            match length {
                ImageMapLength::Pixels(value) => value,
                ImageMapLength::Percent(percent) => {
                    let basis = match index {
                        2 if circle => width.min(height),
                        x if x % 2 == 0 => width,
                        _ => height,
                    };
                    let value = percent / 100.0 * basis;
                    if value.is_finite() { value } else { 0.0 }
                }
            }
        });
        AreaShape::parse(shape, coords)
    } else {
        AreaShape::parse(shape, parse_html_float_list(coords))
    }
}

impl AreaShape {
    fn parse(shape: &str, mut coords: impl Iterator<Item = f64>) -> Option<Self> {
        match shape.to_ascii_lowercase().as_str() {
            "default" => Some(Self::Default),
            "circle" | "circ" => {
                let (x, y, radius) = (coords.next()?, coords.next()?, coords.next()?);
                (radius > 0.0).then_some(Self::Circle { x, y, radius })
            }
            "poly" | "polygon" => {
                let mut vertices = Vec::new();
                while let (Some(x), Some(y)) = (coords.next(), coords.next()) {
                    vertices.push((x, y));
                }
                (vertices.len() >= 3).then_some(Self::Polygon(vertices))
            }
            _ => {
                let (x1, y1, x2, y2) = (
                    coords.next()?,
                    coords.next()?,
                    coords.next()?,
                    coords.next()?,
                );
                (x1 != x2 && y1 != y2).then_some(Self::Rectangle {
                    left: x1.min(x2),
                    top: y1.min(y2),
                    right: x1.max(x2),
                    bottom: y1.max(y2),
                })
            }
        }
    }

    pub fn clipped_bounds(&self, rect: Rect) -> Option<Rect> {
        let (left, top, right, bottom) = self.bounds(rect.2, rect.3);
        let left = left.clamp(0.0, rect.2);
        let top = top.clamp(0.0, rect.3);
        let right = right.clamp(0.0, rect.2);
        let bottom = bottom.clamp(0.0, rect.3);
        (right > left && bottom > top).then_some((
            rect.0 + left,
            rect.1 + top,
            right - left,
            bottom - top,
        ))
    }

    pub fn bounds(&self, width: f64, height: f64) -> (f64, f64, f64, f64) {
        match *self {
            Self::Default => (0.0, 0.0, width, height),
            Self::Rectangle {
                left,
                top,
                right,
                bottom,
            } => (left, top, right, bottom),
            Self::Circle { x, y, radius } => (x - radius, y - radius, x + radius, y + radius),
            Self::Polygon(ref vertices) => {
                let (x, y) = vertices[0];
                vertices
                    .iter()
                    .skip(1)
                    .fold((x, y, x, y), |(left, top, right, bottom), &(x, y)| {
                        (left.min(x), top.min(y), right.max(x), bottom.max(y))
                    })
            }
        }
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        match *self {
            Self::Default => true,
            Self::Rectangle {
                left,
                top,
                right,
                bottom,
            } => x >= left && x <= right && y >= top && y <= bottom,
            Self::Circle {
                x: cx,
                y: cy,
                radius,
            } => (x - cx).hypot(y - cy) <= radius,
            Self::Polygon(ref vertices) => {
                let mut inside = false;
                let (mut x1, mut y1) = vertices[vertices.len() - 1];
                for &(x2, y2) in vertices {
                    let cross = (x - x1) * (y2 - y1) - (y - y1) * (x2 - x1);
                    if cross.abs() < 1e-9
                        && x >= x1.min(x2)
                        && x <= x1.max(x2)
                        && y >= y1.min(y2)
                        && y <= y1.max(y2)
                    {
                        return true;
                    }
                    if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
                        inside = !inside;
                    }
                    (x1, y1) = (x2, y2);
                }
                inside
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contains(shape: &str, coords: &str, x: f64, y: f64) -> bool {
        AreaShape::parse(shape, parse_html_float_list(coords)).is_some_and(|shape| shape.contains(x, y))
    }
    #[test]
    fn shapes_and_invalid_coordinates() {
        assert!(contains("rect", "10,20,40,50", 10., 50.));
        assert!(contains("circle", "20 20 10", 26., 28.));
        assert!(!contains("circle", "20,20,-1", 20., 20.));
        assert!(contains("poly", "0,0,100,0,0,100", 10., 10.));
        assert!(!contains("poly", "0,0,100,0,0,100", 80., 80.));
        assert!(!contains("rect", "0,0,bad,5", 0., 0.));
    }
    #[test]
    fn coordinates_follow_html_list_and_shape_rules() {
        for coords in [
            ";2;2;10;10;",
            ",,2;,;2,;,10 \t\r\n10;;",
            "2%,2in,10cm,1e1",
            "2a2b20c20,2,10,10",
            ".4,.4,10,10",
            "10,10,2,2,90",
        ] {
            assert!(contains("invalid shape", coords, 3., 3.), "{coords:?}");
            assert!(!contains("invalid shape", coords, 11., 9.), "{coords:?}");
        }
        for coords in [
            "2,,10,10",
            "2,2,10,",
            "2\u{b}2\u{b}10\u{b}10",
            "2\u{2000}2\u{2000}10\u{2000}10",
        ] {
            assert!(!contains("rect", coords, 3., 3.), "{coords:?}");
        }
        assert!(contains("circ", "20,40,10,99", 29., 40.));
        assert!(!contains("circle", "20,40,0", 20., 40.));
        assert!(contains(
            "polygon",
            "100,100,120,100,100,120,300,",
            101.,
            119.
        ));
        assert!(!contains(
            "polygon",
            "100,100,120,100,100,120,300,",
            118.,
            118.
        ));
    }
}
