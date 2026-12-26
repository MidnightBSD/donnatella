//! Client-side image map lookup and geometry in intrinsic image coordinates.
use donnatella_dom::{Document, Namespace, NodeId};

#[derive(Debug, PartialEq)]
pub(crate) enum MapHit<'a> {
    Link(&'a str),
    NoLink,
}

pub(crate) fn hit<'a>(
    doc: &'a Document,
    image: NodeId,
    point: (f64, f64),
    rect: (f64, f64, f64, f64),
    natural: Option<(f64, f64)>,
) -> Option<MapHit<'a>> {
    if doc.element_name(image) != Some("img")
        || doc.element_namespace(image) != Some(&Namespace::Html)
    {
        return None;
    }
    let name = doc.get_attribute(image, "usemap")?.strip_prefix('#')?;
    if name.is_empty() || rect.2 <= 0.0 || rect.3 <= 0.0 {
        return None;
    }
    let map = doc
        .get_elements_by_tag_name("map")
        .into_iter()
        .find(|&id| {
            doc.element_namespace(id) == Some(&Namespace::Html)
                && doc.get_attribute(id, "name") == Some(name)
        })?;
    let (nw, nh) = natural
        .filter(|&(w, h)| w > 0.0 && h > 0.0)
        .unwrap_or((rect.2, rect.3));
    let (x, y) = (
        (point.0 - rect.0) * nw / rect.2,
        (point.1 - rect.1) * nh / rect.3,
    );
    if x < 0.0 || y < 0.0 || x > nw || y > nh {
        return None;
    }
    for area in doc.get_elements_by_tag_name("area") {
        if doc.element_namespace(area) != Some(&Namespace::Html) {
            continue;
        }
        let mut parent = doc.parent(area);
        while let Some(id) = parent {
            if doc.element_name(id) == Some("map") {
                break;
            }
            parent = doc.parent(id);
        }
        if parent != Some(map) {
            continue;
        }
        if contains(
            doc.get_attribute(area, "shape").unwrap_or("rect"),
            doc.get_attribute(area, "coords").unwrap_or(""),
            x,
            y,
        ) {
            return Some(match doc.get_attribute(area, "href") {
                Some(href) => MapHit::Link(href),
                None => MapHit::NoLink,
            });
        }
    }
    None
}

fn contains(shape: &str, coords: &str, x: f64, y: f64) -> bool {
    if shape.eq_ignore_ascii_case("default") {
        return true;
    }
    let points: Option<Vec<f64>> = coords
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|v| !v.is_empty())
        .map(|v| v.parse::<f64>().ok().filter(|n| n.is_finite()))
        .collect();
    let Some(p) = points else { return false };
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
        let doc = donnatella_html::parse("<map name='nav'><area shape=rect coords='0,0,50,50'><area shape=default href='last'></map><img usemap='#nav'>");
        let img = doc.get_elements_by_tag_name("img")[0];
        let rect = (10., 20., 200., 200.);
        assert_eq!(
            hit(&doc, img, (60., 70.), rect, Some((100., 100.))),
            Some(MapHit::NoLink)
        );
        assert_eq!(
            hit(&doc, img, (160., 170.), rect, Some((100., 100.))),
            Some(MapHit::Link("last"))
        );
    }
    #[test]
    fn xhtml_map() {
        let doc = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><body><map name='m'><area shape='circle' coords='10,10,10' href='next'/></map><img usemap='#m'/></body></html>").unwrap();
        let img = doc.get_elements_by_tag_name("img")[0];
        assert_eq!(
            hit(&doc, img, (10., 10.), (0., 0., 30., 30.), None),
            Some(MapHit::Link("next"))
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
            Some(MapHit::Link("next"))
        );
    }
}
