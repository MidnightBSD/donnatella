//! Image map association, geometry and activation.
use donnatella_dom::{Document, NodeId, parse_html_float_list};
use donnatella_layout::{BoxKind, BoxNode, Visibility};
use donnatella_net::Url;

#[derive(Debug, PartialEq)]
pub(crate) enum MapHit<'a> {
    Link { area: NodeId, href: &'a str },
    NoLink,
}

pub(crate) fn hit<'a>(
    doc: &'a Document,
    image: NodeId,
    point: (f64, f64),
    rect: (f64, f64, f64, f64),
) -> Option<MapHit<'a>> {
    let area = area_at(doc, image, point, rect)?;
    Some(match region_href(doc, area) {
        Some(href) => MapHit::Link { area, href },
        None => MapHit::NoLink,
    })
}

/// Return the region even if it has no hyperlink, for correct click targeting.
pub(crate) fn area_at(
    doc: &Document,
    image: NodeId,
    point: (f64, f64),
    rect: (f64, f64, f64, f64),
) -> Option<NodeId> {
    let map = image_map(doc, image)?;
    let (x, y) = (point.0 - rect.0, point.1 - rect.1);
    if rect.2 <= 0.0 || rect.3 <= 0.0 || x < 0.0 || y < 0.0 || x >= rect.2 || y >= rect.3 {
        return None;
    }
    map_regions(doc, map).find(|&area| area_shape(doc, area).is_some_and(|shape| shape.contains(x, y)))
}

fn legacy_map(doc: &Document) -> bool {
    doc.legacy_html_compatibility || doc.content_type == Some("application/xhtml+xml")
}

pub(crate) fn has_map(doc: &Document, image: NodeId) -> bool {
    doc.has_attribute(image, "usemap")
        && (doc.is_html_element(image, "img")
            || legacy_map(doc) && doc.is_html_element(image, "object"))
}

fn image_map(doc: &Document, image: NodeId) -> Option<NodeId> {
    if !has_map(doc, image) {
        return None;
    }
    let name = doc.get_attribute(image, "usemap")?.strip_prefix('#')?;
    if name.is_empty() {
        return None;
    }
    doc.get_elements_by_tag_name("map")
        .into_iter()
        .find(|&map| {
            doc.is_html_element(map, "map") && doc.get_attribute(map, "name") == Some(name)
        })
}

fn containing_map(doc: &Document, area: NodeId) -> Option<NodeId> {
    std::iter::successors(doc.parent(area), |&node| doc.parent(node))
        .find(|&node| doc.is_html_element(node, "map"))
}

fn region_tag(doc: &Document, map: NodeId) -> &'static str {
    // HTML 4 uses the anchors in block content when the map mixes the
    // block-content and area forms.
    if legacy_map(doc) && doc.children(map).iter().any(|&node| {
        doc.is_element(node) && !doc.is_html_element(node, "area")
    }) {
        "a"
    } else {
        "area"
    }
}

fn map_regions(doc: &Document, map: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let tag = region_tag(doc, map);
    doc.get_elements_by_tag_name(tag)
        .into_iter()
        .filter(move |&area| doc.is_html_element(area, tag) && containing_map(doc, area) == Some(map))
}

fn region_href(doc: &Document, area: NodeId) -> Option<&str> {
    if legacy_map(doc) && doc.is_html_element(area, "area") && doc.has_attribute(area, "nohref") {
        return None;
    }
    doc.get_attribute(area, "href")
}

pub(crate) fn links(doc: &Document, image: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    image_map(doc, image)
        .into_iter()
        .flat_map(move |map| map_regions(doc, map))
        .filter(|&area| region_href(doc, area).is_some())
}

pub(crate) fn area_href(doc: &Document, image: NodeId, area: NodeId) -> Option<&str> {
    let map = image_map(doc, image)?;
    if doc.is_html_element(area, region_tag(doc, map)) && containing_map(doc, area) == Some(map) {
        region_href(doc, area)
    } else {
        None
    }
}

pub(crate) fn allows_focus(doc: &Document, image: NodeId) -> bool {
    crate::form_state::disclosure_visible(doc, image)
        && !std::iter::successors(Some(image), |&node| doc.parent(node))
            .any(|node| doc.has_attribute(node, "inert"))
}

pub(crate) fn image_box<'a>(doc: &Document, root: &'a BoxNode, image: NodeId) -> Option<&'a BoxNode> {
    let image_box = replaced_box(root, image)?;
    (doc.is_html_element(image, "img") || image_box.image_content_rect().is_some())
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

pub(crate) fn resolved_link_url(doc: &Document, href: &str) -> Option<Url> {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = donnatella_render::resolve_document_base(doc, document_url.as_ref());
    Url::parse_with_base_and_encoding(href, base.as_ref(), doc.character_encoding).ok()
}

pub(crate) fn link_url(doc: &Document, href: &str) -> String {
    resolved_link_url(doc, href).map_or_else(|| href.to_owned(), |url| url.to_string())
}

type Rect = (f64, f64, f64, f64);

pub(crate) enum FocusOutline {
    Rectangle(Rect),
    Area(AreaOutline),
}

impl FocusOutline {
    pub(crate) fn paint(&self, cr: &cairo::Context) -> Result<(), cairo::Error> {
        match self {
            Self::Rectangle((x, y, width, height)) => {
                cr.rectangle(*x, *y, *width, *height);
                stroke_focus(cr)
            }
            Self::Area(outline) => outline.paint(cr),
        }
    }

    pub(crate) fn bounds(&self) -> Option<Rect> {
        match self {
            Self::Rectangle(rect) => Some(*rect),
            Self::Area(outline) => outline.visible_bounds(),
        }
    }
}

fn stroke_focus(cr: &cairo::Context) -> Result<(), cairo::Error> {
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.set_line_width(5.0);
    cr.stroke_preserve()?;
    cr.set_source_rgb(0.0, 0.25, 0.85);
    cr.set_line_width(3.0);
    cr.stroke()
}

/// Keep the original local path and the visible image clip while mapping it
/// through embedded viewports.
pub(crate) struct AreaOutline {
    shape: AreaShape,
    image: Rect,
    clip: Rect,
    scale: [f64; 2],
}

impl AreaOutline {
    pub(crate) fn paint(&self, cr: &cairo::Context) -> Result<(), cairo::Error> {
        cr.save()?;
        cr.rectangle(self.clip.0, self.clip.1, self.clip.2, self.clip.3);
        cr.clip();
        cr.save()?;
        cr.translate(self.image.0, self.image.1);
        cr.scale(self.scale[0], self.scale[1]);
        self.shape.append_path(cr, self.image.2, self.image.3);
        cr.restore()?;
        stroke_focus(cr)?;
        cr.restore()
    }

    fn visible_bounds(&self) -> Option<Rect> {
        let (left, top, right, bottom) = self.shape.bounds(self.image.2, self.image.3);
        let left = (self.image.0 + left * self.scale[0]).max(self.clip.0);
        let top = (self.image.1 + top * self.scale[1]).max(self.clip.1);
        let right = (self.image.0 + right * self.scale[0]).min(self.clip.0 + self.clip.2);
        let bottom = (self.image.1 + bottom * self.scale[1]).min(self.clip.1 + self.clip.3);
        (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
    }

    /// Scale the path and intersect its clip with the parent viewport.
    pub(crate) fn project(
        mut self, bounds: [f64; 4], raster: [u32; 2], offset: [f64; 2],
    ) -> Option<Self> {
        let [x, y, width, height] = bounds;
        if width <= 0.0 || height <= 0.0 || raster.contains(&0) {
            return None;
        }
        let sx = width / f64::from(raster[0]);
        let sy = height / f64::from(raster[1]);
        let to_x = |value| x + (value - offset[0]) * sx;
        let to_y = |value| y + (value - offset[1]) * sy;
        let left = to_x(self.clip.0).max(x);
        let top = to_y(self.clip.1).max(y);
        let right = to_x(self.clip.0 + self.clip.2).min(x + width);
        let bottom = to_y(self.clip.1 + self.clip.3).min(y + height);
        if right <= left || bottom <= top {
            return None;
        }
        (self.image.0, self.image.1) = (to_x(self.image.0), to_y(self.image.1));
        self.scale = [self.scale[0] * sx, self.scale[1] * sy];
        self.clip = (left, top, right - left, bottom - top);
        Some(self)
    }
}

pub(crate) fn focus_outline(doc: &Document, area: NodeId, rect: Rect) -> Option<AreaOutline> {
    let shape = area_shape(doc, area)?;
    shape.clipped_bounds(rect)?;
    Some(AreaOutline { shape, image: rect, clip: rect, scale: [1.0; 2] })
}

pub(crate) fn outline_in_tree(doc: &Document, tree: &donnatella_layout::BoxTree, area: NodeId) -> Option<AreaOutline> {
    if !doc.is_html_element(area, "area") || !allows_focus(doc, area) || !doc.dialog_allows_interaction(area) {
        return None;
    }
    doc.get_elements_by_tag_name("*").into_iter().find_map(|image| {
        if !has_map(doc, image) || !allows_focus(doc, image) || !doc.dialog_allows_interaction(image)
            || !links(doc, image).any(|link| link == area)
        {
            return None;
        }
        focus_outline(doc, area, crate::image_rect(image_box(doc, &tree.root, image)?))
    })
}

pub(crate) fn outline_in_nested(
    doc: &Document, tree: &donnatella_layout::BoxTree,
    nested: &std::collections::HashMap<NodeId, crate::embedded::EmbeddedDocument>,
    path: &[crate::embedded::LiveHop], area: NodeId,
) -> Option<AreaOutline> {
    let Some((hop, rest)) = path.split_first() else { return outline_in_tree(doc, tree, area) };
    let child = nested.get(&hop.node)?;
    let current = crate::embedded::LiveHop::from_presented(doc, hop.node, child)?;
    if !hop.matches(doc) || !std::sync::Arc::ptr_eq(&current.token, &hop.token) {
        return None;
    }
    outline_in_nested(&child.document, &child.tree, &child.nested, rest, area)?.project(
        crate::embedded::nested_iframe_bounds(&tree.root, hop.node)?,
        [child.image.width, child.image.height], child.viewport_offset(),
    )
}

pub(crate) fn focus_bounds(doc: &Document, area: NodeId, rect: Rect) -> Option<Rect> {
    area_shape(doc, area)?.clipped_bounds(rect)
}

pub(crate) fn server_suffix(
    doc: &Document,
    image: NodeId,
    point: (f64, f64),
    rect: Rect,
) -> Option<String> {
    if !doc.is_html_element(image, "img") || !doc.has_attribute(image, "ismap") {
        return None;
    }
    let x = (point.0 - rect.0).max(0.0) as u64;
    let y = (point.1 - rect.1).max(0.0) as u64;
    Some(format!("?{x},{y}"))
}

enum AreaShape {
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

fn area_shape(doc: &Document, area: NodeId) -> Option<AreaShape> {
    AreaShape::parse(
        doc.content_attribute(area, "shape").unwrap_or("rect"),
        doc.content_attribute(area, "coords").unwrap_or(""),
    )
}

impl AreaShape {
    fn parse(shape: &str, coords: &str) -> Option<Self> {
        let mut coords = parse_html_float_list(coords);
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

    fn append_path(&self, cr: &cairo::Context, width: f64, height: f64) {
        match self {
            Self::Default => cr.rectangle(0.0, 0.0, width, height),
            Self::Rectangle { left, top, right, bottom } => {
                cr.rectangle(*left, *top, right - left, bottom - top);
            }
            Self::Circle { x, y, radius } => {
                cr.arc(*x, *y, *radius, 0.0, std::f64::consts::TAU);
                cr.close_path();
            }
            Self::Polygon(vertices) => {
                let (x, y) = vertices[0];
                cr.move_to(x, y);
                for &(x, y) in &vertices[1..] {
                    cr.line_to(x, y);
                }
                cr.close_path();
            }
        }
    }

    fn clipped_bounds(&self, rect: Rect) -> Option<Rect> {
        let (left, top, right, bottom) = self.bounds(rect.2, rect.3);
        let left = left.clamp(0.0, rect.2);
        let top = top.clamp(0.0, rect.3);
        let right = right.clamp(0.0, rect.2);
        let bottom = bottom.clamp(0.0, rect.3);
        (right > left && bottom > top).then_some((
            rect.0 + left, rect.1 + top, right - left, bottom - top,
        ))
    }

    fn bounds(&self, width: f64, height: f64) -> (f64, f64, f64, f64) {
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

    #[test]
    fn circle_and_polygon_outlines_follow_their_paths() {
        let doc = donnatella_html::parse_document(concat!(
            "<map name=m><area id=circle shape=circle coords='35,35,20' href=/circle>",
            "<area id=triangle shape=poly coords='75,15,95,55,55,55' href=/triangle></map>",
        ));
        let circle = doc.get_element_by_id("circle").unwrap();
        let triangle = doc.get_element_by_id("triangle").unwrap();
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 220, 100).unwrap();
        let image = (0.0, 0.0, 100.0, 70.0);
        {
            let cr = cairo::Context::new(&surface).unwrap();
            focus_outline(&doc, circle, image).unwrap().paint(&cr).unwrap();
            let outline = focus_outline(&doc, triangle, image).unwrap()
                .project([95.0, 5.0, 110.0, 70.0], [100, 70], [12.0, 0.0]).unwrap();
            assert_eq!(outline.visible_bounds(), Some((142.3, 20.0, 44.0, 40.0)));
            outline.paint(&cr).unwrap();
        }
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let painted = |x: usize, y: usize| data[y * stride + x * 4..][..4] != [0; 4];
        assert!(painted(35, 15), "circle rim is painted");
        assert!(!painted(15, 15), "circle corner is outside the path");
        assert!(painted(164, 60), "projected triangle base is painted");
        assert!(!painted(143, 20), "triangle corner is outside the path");
    }


    fn contains(shape: &str, coords: &str, x: f64, y: f64) -> bool {
        AreaShape::parse(shape, coords).is_some_and(|shape| shape.contains(x, y))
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

    #[test]
    fn map_lookup_displayed_coordinates_order_and_nohref() {
        let doc = donnatella_html::parse(
            "<map name='nav'><area shape=rect coords='0,0,50,50'><area shape=default href='last'></map><img usemap='#nav'>",
        );
        let img = doc.get_elements_by_tag_name("img")[0];
        let rect = (10., 20., 200., 200.);
        assert_eq!(hit(&doc, img, (59., 69.), rect), Some(MapHit::NoLink));
        assert_eq!(
            hit(&doc, img, (61., 71.), rect),
            Some(MapHit::Link {
                area: doc.get_elements_by_tag_name("area")[1],
                href: "last"
            })
        );
    }
    #[test]
    fn focus_links_and_bounds_follow_the_associated_image() {
        let doc = donnatella_html::parse(
            "\
            <img id='other' usemap='#other'>\
            <img id='image' usemap='#navigation'>\
            <map name='navigation'>\
                <area id='rect' coords='-10,10,50,70' href='rectangle'>\
                <area id='disabled' shape='default'>\
                <area id='circle' shape='circle' coords='75,25,10' href='center'>\
            </map>",
        );
        let image = doc.get_element_by_id("image").unwrap();
        let other = doc.get_element_by_id("other").unwrap();
        let rect = doc.get_element_by_id("rect").unwrap();
        let circle = doc.get_element_by_id("circle").unwrap();
        let disabled = doc.get_element_by_id("disabled").unwrap();
        assert_eq!(links(&doc, image).collect::<Vec<_>>(), [rect, circle]);
        assert_eq!(links(&doc, other).count(), 0);
        assert_eq!(area_href(&doc, other, rect), None);
        assert_eq!(area_href(&doc, image, disabled), None);
        assert_eq!(area_href(&doc, image, rect), Some("rectangle"));
        let displayed = (10., 20., 200., 100.);
        assert_eq!(
            focus_bounds(&doc, rect, displayed),
            Some((10., 30., 50., 60.))
        );
        assert_eq!(
            focus_bounds(&doc, circle, displayed),
            Some((75., 35., 20., 20.))
        );
    }

    #[test]
    fn server_coordinates_and_hyperlink_suffix() {
        let mut doc = donnatella_html::parse(
            "\
            <base href='/other/'><a href='destination?choice=1#marker'>\
            <img id='map' ismap><img id='normal'></a>",
        );
        doc.url = Some("https://example.com/current/page".into());
        let image = doc.get_element_by_id("map").unwrap();
        let normal = doc.get_element_by_id("normal").unwrap();
        let rect = (50., 70., 200., 140.);
        let click = (75.8, 99.3);
        assert_eq!(server_suffix(&doc, normal, click, rect), None);
        assert_eq!(
            server_suffix(&doc, image, (42., 69.), rect).as_deref(),
            Some("?0,0")
        );
        let mut url = link_url(&doc, "destination?choice=1#marker");
        url.push_str(&server_suffix(&doc, image, click, rect).unwrap());
        assert_eq!(
            url,
            "https://example.com/other/destination?choice=1#marker?25,29"
        );
    }

    #[test]
    fn xhtml_map() {
        let doc = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body><map name='m'><area shape='circle' coords='10,10,10' href='next'/></map><img usemap='#m'/></body></html>").unwrap();
        let img = doc.get_elements_by_tag_name("img")[0];
        assert_eq!(
            hit(&doc, img, (10., 10.), (0., 0., 30., 30.)),
            Some(MapHit::Link {
                area: doc.get_elements_by_tag_name("area")[0],
                href: "next"
            })
        );
    }

    #[test]
    fn html4_map() {
        let doc = donnatella_html::parse_with_mode(
            "<map name='m'><area shape='rect' coords='0,0,30,30' href='next'></map><img usemap='#m'>",
            donnatella_html::ParserMode::Html4,
        );
        let img = doc.get_elements_by_tag_name("img")[0];
        assert_eq!(
            hit(&doc, img, (10., 10.), (0., 0., 30., 30.)),
            Some(MapHit::Link {
                area: doc.get_elements_by_tag_name("area")[0],
                href: "next"
            })
        );
    }

    #[test]
    fn only_decoded_object_images_have_map_geometry() {
        use donnatella_layout::{Layout, MockMetrics, box_tree::ImageSizes, style_page};
        use std::collections::{HashMap, HashSet};

        let doc = donnatella_html::parse_document(
            "<!DOCTYPE HTML PUBLIC '-//W3C//DTD HTML 4.01//EN'>
            <object id='image' data='nav.png' usemap='#nav'></object>
            <object id='document' data='page.html' usemap='#nav'></object>
            <object id='fallback' data='missing.png' usemap='#nav'>Alternate text</object>
            <map name='nav'><area id='link' shape='rect' coords='0,0,20,20' href='next'></map>",
        );
        let image = doc.get_element_by_id("image").unwrap();
        let document = doc.get_element_by_id("document").unwrap();
        let fallback = doc.get_element_by_id("fallback").unwrap();
        let link = doc.get_element_by_id("link").unwrap();
        let width = 400.;
        let page = style_page(&doc, "#image { padding: 4px; border: 3px solid }", Some(width), None);
        let mut tree = page.build_box_tree(&doc, ImageSizes {
            replaced: &HashMap::from([(image, (40, 40)), (document, (40, 40))]),
            unavailable: &HashSet::new(),
            markers: &HashMap::new(),
            objects: &HashSet::from([image, document]),
            object_images: &HashSet::from([image]),
        });
        Layout::new(&MockMetrics).run(&mut tree, width);

        let image_box = image_box(&doc, &tree.root, image).unwrap();
        let rect = crate::image_rect(image_box);
        assert_eq!(rect, (image_box.x + 7., image_box.y + 7., 40., 40.));
        assert_eq!(hit(&doc, image, (image_box.x + 4., image_box.y + 4.), rect), None);
        assert_eq!(
            hit(&doc, image, (rect.0 + 5., rect.1 + 5.), rect),
            Some(MapHit::Link { area: link, href: "next" })
        );
        assert!(super::image_box(&doc, &tree.root, document).is_none());
        assert!(super::image_box(&doc, &tree.root, fallback).is_none());

        let mut forms = crate::form_state::FormState::default();
        forms.focus_map_area(&doc, link, image);
        assert_eq!(forms.focus_target(&doc), Some(link));
        assert_eq!(forms.map_area_image(&doc, link), Some(image));
        let outlines = crate::focus_outlines(&forms, &doc, &tree);
        assert_eq!(outlines.iter().filter_map(FocusOutline::bounds).collect::<Vec<_>>(),
            [(rect.0, rect.1, 20., 20.)]);
    }

    #[test]
    fn legacy_shaped_anchors_define_object_map_regions() {
        let markup = "
            <object id='image' usemap='#nav'>
                <map name='nav'>
                    <area shape='default' href='ignored'>
                    <p><a shape='circle' coords='10,10,5'>Inactive</a>
                    <a id='link' shape='rect' coords='0,0,30,30' href='next'>Next</a></p>
                </map>
            </object>";
        let doc = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
        let image = doc.get_element_by_id("image").unwrap();
        let link = doc.get_element_by_id("link").unwrap();
        let rect = (0., 0., 40., 40.);
        assert_eq!(hit(&doc, image, (10., 10.), rect), Some(MapHit::NoLink));
        assert_eq!(hit(&doc, image, (4., 4.), rect), Some(MapHit::Link { area: link, href: "next" }));
        assert_eq!(hit(&doc, image, (35., 35.), rect), None);
        assert_eq!(links(&doc, image).collect::<Vec<_>>(), [link]);
        assert_eq!(area_href(&doc, image, link), Some("next"));

        let modern = donnatella_html::parse(markup);
        let object = modern.get_element_by_id("image").unwrap();
        assert!(!has_map(&modern, object));
    }
}
