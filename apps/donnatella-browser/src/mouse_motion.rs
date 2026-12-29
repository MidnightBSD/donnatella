//! Mouse input and image-map cursors for a live document.
use donnatella_dom::NodeId;
use donnatella_js::{JsEngine, MousePosition};

use crate::{cursor, embedded, form_state, image_map, page_runtime::MapClick};

pub(crate) struct Motion {
    pub hit: NodeId,
    pub map: Option<MapClick>,
    pub input: MousePosition,
}

#[derive(PartialEq, Eq)]
struct CursorStyle {
    base: String,
    value: Option<String>,
    is_link: bool,
}

#[derive(Default)]
pub(crate) struct State {
    target: Option<NodeId>,
    input: MousePosition,
    cursor: Option<(CursorStyle, cursor::ResolvedCursor)>,
}

impl State {
    pub(crate) fn dispatch(&mut self, engine: &mut JsEngine, motion: Option<&Motion>) -> bool {
        let target = motion.and_then(|motion| {
            self.input = motion.input;
            let doc = engine.host.doc.borrow();
            let node = motion.map.filter(|map| map.is_current(&doc)).map_or(motion.hit, |map| map.area);
            (doc.is_connected(node) && doc.dialog_allows_interaction(node)
                && form_state::disclosure_visible(&doc, node)).then_some(node)
        });
        let previous = std::mem::replace(&mut self.target, target);
        if target.is_none() && previous.is_none() {
            return false;
        }
        let _ = engine.dispatch_native_mouse_motion(previous, target, self.input);
        true
    }

    pub(crate) fn cursor(
        &mut self,
        engine: &JsEngine,
        motion: Option<&Motion>,
        fetch: impl FnMut(&str) -> Option<Vec<u8>>,
    ) -> Option<cursor::ResolvedCursor> {
        let region = motion.and_then(|motion| motion.map)
            .filter(|map| map.is_current(&engine.host.doc.borrow()));
        let Some(region) = region else {
            self.cursor = None;
            return None;
        };
        let (base, is_link) = {
            let doc = engine.host.doc.borrow();
            let address = doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok());
            let base = donnatella_render::resolve_document_base(&doc, address.as_ref())
                .map_or_else(String::new, |url| url.to_string());
            let is_link = image_map::area_href(&doc, region.image, region.area).is_some();
            (base, is_link)
        };
        let value = engine.image_map_cursor(region.image, region.area);
        let style = CursorStyle { base, value, is_link };
        if self.cursor.as_ref().is_none_or(|(current, _)| current != &style) {
            let blobs = engine.blob_url_loader();
            let mut fetch = fetch;
            let resolved = cursor::resolve(
                style.value.as_deref(), &style.base, engine.allows_local_files(), style.is_link,
                |url| {
                    if embedded::is_blob_url(url) {
                        blobs.fetch(url).map(|response| response.body)
                    } else {
                        fetch(url)
                    }
                },
            );
            self.cursor = Some((style, resolved));
        }
        self.cursor.as_ref().map(|(_, resolved)| resolved.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_map_region_stops_receiving_motion_and_loses_its_cursor() {
        let doc = donnatella_html::parse_document(
            "<!doctype html><img id=image usemap='#m'>
             <map name=m><area id=region coords='0,0,30,30' style='cursor:crosshair'></map>",
        );
        let image = doc.get_element_by_id("image").unwrap();
        let area = doc.get_element_by_id("region").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.eval(
            "const trace = [];
             const region = document.getElementById('region');
             region.addEventListener('mouseover', () => trace.push('enter'));
             region.addEventListener('mouseout', e => trace.push(e.relatedTarget.id));",
        ).unwrap();
        let motion = Motion {
            hit: image,
            map: Some(MapClick {
                image, area, point: (10.0, 10.0), rect: (0.0, 0.0, 60.0, 60.0),
            }),
            input: MousePosition { client: [10, 10], ..Default::default() },
        };
        let mut mouse = State::default();
        assert!(mouse.dispatch(&mut engine, Some(&motion)));
        assert!(mouse.cursor(&engine, Some(&motion), |_| None).is_some());
        engine.eval("region.coords = '40,40,50,50'").unwrap();
        assert!(mouse.dispatch(&mut engine, Some(&motion)));
        assert!(mouse.cursor(&engine, Some(&motion), |_| None).is_none());
        let trace = engine.eval("trace.join(',')").unwrap();
        assert_eq!(trace.as_string().unwrap().to_std_string_escaped(), "enter,image");
    }
}
