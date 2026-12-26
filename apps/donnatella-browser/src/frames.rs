//! Frameset fallback while child browsing contexts are not yet available.
use donnatella_dom::{Document, Namespace, NodeId};

fn frameset(doc: &Document) -> Option<NodeId> {
    let root = doc.document_element()?;
    doc.children(root).iter().copied().find(|&child| {
        doc.element_name(child) == Some("frameset")
            && doc.element_namespace(child) == Some(&Namespace::Html)
    })
}

/// Convert the fallback into a regular document for the existing page pipeline.
/// HTML noframes is raw text; XHTML noframes contains parsed XML children.
pub(crate) fn fallback(doc: &Document, is_xml: bool) -> Option<Document> {
    frameset(doc)?;
    let node = doc.get_elements_by_tag_name("noframes").into_iter().find(|&id| {
        doc.element_namespace(id) == Some(&Namespace::Html)
    })?;
    let html = if is_xml {
        let mut html = String::new();
        for &child in doc.children(node) {
            donnatella_dom::serialize::serialize_node(doc, child, &mut html);
        }
        html
    } else {
        doc.text_content(node)
    };
    Some(donnatella_html::parse(&html))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn html_fallback_is_parsed_as_markup() {
        let doc = donnatella_html::parse("<frameset><frame src='a'><noframes><body><a href='next'>Fallback</a></body></noframes></frameset>");
        let fallback = fallback(&doc, false).unwrap();
        let link = fallback.get_elements_by_tag_name("a")[0];
        assert_eq!(fallback.get_attribute(link, "href"), Some("next"));
        assert_eq!(fallback.text_content(link), "Fallback");
    }
    #[test]
    fn xhtml_fallback_and_ordinary_page() {
        let doc = donnatella_xml::parse("<html xmlns='http://www.w3.org/1999/xhtml'><frameset><frame src='a'/><noframes><body><p>Fallback</p></body></noframes></frameset></html>").unwrap();
        let fallback = fallback(&doc, true).unwrap();
        assert_eq!(fallback.text_content(fallback.get_elements_by_tag_name("p")[0]), "Fallback");
        assert!(super::fallback(&donnatella_html::parse("<body>normal</body>"), false).is_none());
    }
}
