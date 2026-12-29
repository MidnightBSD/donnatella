//! XML response parsing shared by tabs and embedded browsing contexts.

use donnatella_dom::Document;

fn declared_xml_type(content_type: &str) -> Option<&'static str> {
    let mime = content_type.split(';').next()?.trim().to_ascii_lowercase();
    Some(match mime.as_str() {
        "application/xhtml+xml" => "application/xhtml+xml",
        "image/svg+xml" => "image/svg+xml",
        "text/xml" => "text/xml",
        "application/xml" => "application/xml",
        mime if mime.split_once('/').is_some_and(|(main, subtype)| {
            !main.is_empty() && subtype.len() > 4 && subtype.ends_with("+xml")
        }) =>
        {
            "application/xml"
        }
        _ => return None,
    })
}

/// A declared XML response has an XML error document after a fatal error.
/// Locally inferred XML and other legacy parsing hints retain HTML recovery.
pub(crate) fn parse(
    source: &str,
    url: &str,
    content_type: &str,
    try_xml: bool,
) -> Option<Document> {
    let declared = declared_xml_type(content_type);
    if !try_xml && declared.is_none() {
        return None;
    }
    match donnatella_xml::parse(source) {
        Ok(mut document) => {
            if let Some(mime) = declared {
                document.content_type = Some(mime);
            }
            Some(document)
        }
        Err(error) => {
            eprintln!("[donnatella] xml parse error: {error}");
            let local_file =
                donnatella_net::Url::parse(url).is_ok_and(|url| url.scheme() == "file");
            (declared.is_some() && !local_file).then(|| error_document(&error))
        }
    }
}

fn error_document(error: &donnatella_xml::XmlError) -> Document {
    let mut document = donnatella_xml::parse(
        r#"
        <html xmlns="http://www.w3.org/1999/xhtml">
          <head><title>XML parsing error</title></head>
          <body>
            <h1>XML parsing error</h1>
            <pre id="xml-error" style="white-space: pre-wrap; overflow-wrap: break-word"></pre>
          </body>
        </html>
    "#,
    )
    .expect("well-formed built-in error document");
    // This is a browser-generated XML document, with no SVG representation.
    document.content_type = Some("application/xml");
    document.scripting_enabled = false;
    let diagnostic = document.get_element_by_id("xml-error").unwrap();
    let text = document.create_text(&error.to_string());
    document.append_child(diagnostic, text);
    document
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicitly_typed_xml_errors_never_supply_the_response_markup() {
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><body>
            <p id="payload">Source markup</p><script>window.ran = true;</script><b></p>
            </body></html>"#;
        for mime in [
            " Application/XHTML+XML ; charset=UTF-8",
            "text/xml",
            "application/xml",
            "application/atom+xml",
            "image/svg+xml",
        ] {
            let document = parse(source, "https://example.test/malformed", mime, false).unwrap();
            assert!(document.is_xml);
            assert!(!document.scripting_enabled);
            assert_eq!(document.content_type, Some("application/xml"));
            assert!(document.get_element_by_id("payload").is_none());
            assert!(document.get_elements_by_tag_name("script").is_empty());
            let message = document.get_element_by_id("xml-error").unwrap();
            assert!(document.text_content(message).starts_with("XML error at "));
        }
    }

    #[test]
    fn legacy_xml_detection_can_recover_as_html() {
        let source = "<p>Regular HTML with an omitted end tag";
        assert!(parse(source, "https://example.test/page", "text/html", false).is_none());
        assert!(parse(source, "https://example.test/page.xhtml", "text/html", true).is_none());
        assert!(parse(source, "file:///page.xhtml", "application/xhtml+xml", true).is_none());
        assert!(parse(source, "https://example.test/page", "text/html; xml", true).is_none());
    }
}
