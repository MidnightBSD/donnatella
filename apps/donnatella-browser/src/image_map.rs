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
    let map = image_map(doc, image)?;
    let (x, y) = (point.0 - rect.0, point.1 - rect.1);
    if rect.2 <= 0.0 || rect.3 <= 0.0 || x < 0.0 || y < 0.0 || x >= rect.2 || y >= rect.3 {
        return None;
    }
    for area in map_areas(doc, map) {
        if area_shape(doc, area).is_some_and(|shape| shape.contains(x, y)) {
            return Some(match doc.get_attribute(area, "href") {
                Some(href) => MapHit::Link { area, href },
                None => MapHit::NoLink,
            });
        }
    }
    None
}

fn image_map(doc: &Document, image: NodeId) -> Option<NodeId> {
    if !doc.is_html_element(image, "img") {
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

fn area_map(doc: &Document, area: NodeId) -> Option<NodeId> {
    if !doc.is_html_element(area, "area") {
        return None;
    }
    std::iter::successors(doc.parent(area), |&node| doc.parent(node))
        .find(|&node| doc.is_html_element(node, "map"))
}

fn map_areas(doc: &Document, map: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    doc.get_elements_by_tag_name("area")
        .into_iter()
        .filter(move |&area| area_map(doc, area) == Some(map))
}

pub(crate) fn links(doc: &Document, image: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    image_map(doc, image)
        .into_iter()
        .flat_map(move |map| map_areas(doc, map))
        .filter(|&area| doc.has_attribute(area, "href"))
}

pub(crate) fn area_href(doc: &Document, image: NodeId, area: NodeId) -> Option<&str> {
    let map = image_map(doc, image)?;
    if area_map(doc, area) == Some(map) {
        doc.get_attribute(area, "href")
    } else {
        None
    }
}

pub(crate) fn allows_focus(doc: &Document, image: NodeId) -> bool {
    crate::form_state::disclosure_visible(doc, image)
        && !std::iter::successors(Some(image), |&node| doc.parent(node))
            .any(|node| doc.has_attribute(node, "inert"))
}

pub(crate) fn image_box(root: &BoxNode, image: NodeId) -> Option<&BoxNode> {
    if root.element == Some(image) && root.kind == BoxKind::Replaced {
        return (root.props.visibility == Visibility::Visible
            && root.width > 0.0
            && root.height > 0.0)
            .then_some(root);
    }
    root.children
        .iter()
        .find_map(|child| image_box(child, image))
}

pub(crate) fn link_url(doc: &Document, href: &str) -> String {
    let document_url = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
    let base = donnatella_render::resolve_document_base(doc, document_url.as_ref());
    Url::parse_with_base(href, base.as_ref())
        .map_or_else(|_| href.to_owned(), |url| url.to_string())
}

pub(crate) fn paint_focus(surface: &cairo::ImageSurface, bounds: Rect) -> Result<(), cairo::Error> {
    let cr = cairo::Context::new(surface)?;
    cr.rectangle(bounds.0, bounds.1, bounds.2, bounds.3);
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.set_line_width(5.0);
    cr.stroke_preserve()?;
    cr.set_source_rgb(0.0, 0.25, 0.85);
    cr.set_line_width(3.0);
    cr.stroke()
}

type Rect = (f64, f64, f64, f64);

pub(crate) fn focus_bounds(doc: &Document, area: NodeId, rect: Rect) -> Option<Rect> {
    let (left, top, right, bottom) = area_shape(doc, area)?.bounds(rect.2, rect.3);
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
}
