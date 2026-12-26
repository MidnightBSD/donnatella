//! Image map association, geometry and activation.
use donnatella_dom::{Document, NodeId};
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
    natural: Option<(f64, f64)>,
) -> Option<MapHit<'a>> {
    let map = image_map(doc, image)?;
    if rect.2 <= 0.0 || rect.3 <= 0.0 {
        return None;
    }
    let (nw, nh) = intrinsic_size(rect, natural);
    let (x, y) = (
        (point.0 - rect.0) * nw / rect.2,
        (point.1 - rect.1) * nh / rect.3,
    );
    if x < 0.0 || y < 0.0 || x > nw || y > nh {
        return None;
    }
    for area in map_areas(doc, map) {
        if contains(
            doc.get_attribute(area, "shape").unwrap_or("rect"),
            doc.get_attribute(area, "coords").unwrap_or(""),
            x,
            y,
        ) {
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
    let base = doc
        .get_elements_by_tag_name("base")
        .into_iter()
        .filter(|&node| doc.is_html_element(node, "base"))
        .find_map(|node| doc.get_attribute(node, "href"))
        .and_then(|href| Url::parse_with_base(href, document_url.as_ref()).ok());
    Url::parse_with_base(href, base.as_ref().or(document_url.as_ref()))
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

fn intrinsic_size(rect: Rect, natural: Option<(f64, f64)>) -> (f64, f64) {
    natural
        .filter(|&(w, h)| w > 0.0 && h > 0.0)
        .unwrap_or((rect.2, rect.3))
}

type Rect = (f64, f64, f64, f64);

pub(crate) fn focus_bounds(
    doc: &Document,
    area: NodeId,
    rect: Rect,
    natural: Option<(f64, f64)>,
) -> Option<Rect> {
    let shape = doc
        .get_attribute(area, "shape")
        .unwrap_or("rect")
        .to_ascii_lowercase();
    let (nw, nh) = intrinsic_size(rect, natural);
    let (left, top, right, bottom) = if shape == "default" {
        (0.0, 0.0, nw, nh)
    } else {
        let points = points(doc.get_attribute(area, "coords").unwrap_or(""))?;
        match (shape.as_str(), points.as_slice()) {
            ("rect" | "rectangle", &[x1, y1, x2, y2]) => {
                (x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2))
            }
            ("circle" | "circ", &[x, y, r]) if r >= 0.0 => (x - r, y - r, x + r, y + r),
            ("poly" | "polygon", points) if points.len() >= 6 && points.len() % 2 == 0 => {
                let mut bounds = (points[0], points[1], points[0], points[1]);
                for pair in points.chunks_exact(2) {
                    bounds = (
                        bounds.0.min(pair[0]),
                        bounds.1.min(pair[1]),
                        bounds.2.max(pair[0]),
                        bounds.3.max(pair[1]),
                    );
                }
                bounds
            }
            _ => return None,
        }
    };
    let left = left.clamp(0.0, nw);
    let top = top.clamp(0.0, nh);
    let right = right.clamp(0.0, nw);
    let bottom = bottom.clamp(0.0, nh);
    (right > left && bottom > top).then_some((
        rect.0 + left * rect.2 / nw,
        rect.1 + top * rect.3 / nh,
        (right - left) * rect.2 / nw,
        (bottom - top) * rect.3 / nh,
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

fn points(coords: &str) -> Option<Vec<f64>> {
    coords
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|v| !v.is_empty())
        .map(|v| v.parse::<f64>().ok().filter(|n| n.is_finite()))
        .collect()
}

fn contains(shape: &str, coords: &str, x: f64, y: f64) -> bool {
    if shape.eq_ignore_ascii_case("default") {
        return true;
    }
    let Some(p) = points(coords) else {
        return false;
    };
    if shape.eq_ignore_ascii_case("rect") || shape.eq_ignore_ascii_case("rectangle") {
        p.len() == 4
            && x >= p[0].min(p[2])
            && x <= p[0].max(p[2])
            && y >= p[1].min(p[3])
            && y <= p[1].max(p[3])
    } else if shape.eq_ignore_ascii_case("circle") || shape.eq_ignore_ascii_case("circ") {
        p.len() == 3 && p[2] >= 0.0 && (x - p[0]).hypot(y - p[1]) <= p[2]
    } else if shape.eq_ignore_ascii_case("poly") || shape.eq_ignore_ascii_case("polygon") {
        if p.len() < 6 || p.len() % 2 != 0 {
            return false;
        }
        let mut inside = false;
        let mut j = p.len() - 2;
        for i in (0..p.len()).step_by(2) {
            let (x1, y1, x2, y2) = (p[j], p[j + 1], p[i], p[i + 1]);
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
            j = i;
        }
        inside
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn map_lookup_scaling_order_and_nohref() {
        let doc = donnatella_html::parse(
            "<map name='nav'><area shape=rect coords='0,0,50,50'><area shape=default href='last'></map><img usemap='#nav'>",
        );
        let img = doc.get_elements_by_tag_name("img")[0];
        let rect = (10., 20., 200., 200.);
        assert_eq!(
            hit(&doc, img, (60., 70.), rect, Some((100., 100.))),
            Some(MapHit::NoLink)
        );
        assert_eq!(
            hit(&doc, img, (160., 170.), rect, Some((100., 100.))),
            Some(MapHit::Link { area: doc.get_elements_by_tag_name("area")[1], href: "last" })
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
        let intrinsic = Some((100., 50.));
        assert_eq!(
            focus_bounds(&doc, rect, displayed, intrinsic),
            Some((10., 40., 100., 80.))
        );
        assert_eq!(
            focus_bounds(&doc, circle, displayed, intrinsic),
            Some((140., 50., 40., 40.))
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
            hit(&doc, img, (10., 10.), (0., 0., 30., 30.), None),
            Some(MapHit::Link { area: doc.get_elements_by_tag_name("area")[0], href: "next" })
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
            hit(&doc, img, (10., 10.), (0., 0., 30., 30.), None),
            Some(MapHit::Link { area: doc.get_elements_by_tag_name("area")[0], href: "next" })
        );
    }
}
