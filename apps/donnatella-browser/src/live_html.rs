//! Build the authoritative HTML tree while the script engine is attached.

use donnatella_dom::{Document, NodeId};
use donnatella_html::{ParserMode, ScriptedParser};

pub(crate) fn start(
    markup: &str,
    snapshot: &mut Document,
    mut restore: impl FnMut(&mut Document, NodeId) + 'static,
) -> Option<ScriptedParser> {
    if !snapshot.scripting_enabled
        || snapshot.is_xml
        || snapshot
            .content_type
            .is_some_and(|kind| kind != "text/html")
        || snapshot.get_elements_by_tag_name("script").is_empty()
    {
        return None;
    }
    let mode = if snapshot.legacy_html_compatibility {
        ParserMode::Html4
    } else {
        ParserMode::Html5
    };
    let (mut parser, mut document) = ScriptedParser::new(markup, mode);
    document.character_encoding = snapshot.character_encoding;
    document.content_type = snapshot.content_type;
    document.url.clone_from(&snapshot.url);
    document.set_policy(snapshot.policy.clone());
    document
        .inherited_base_url
        .clone_from(&snapshot.inherited_base_url);
    document
        .container_frame_margin_width
        .clone_from(&snapshot.container_frame_margin_width);
    document
        .container_frame_margin_height
        .clone_from(&snapshot.container_frame_margin_height);
    document.initialize_preferred_stylesheet_set(
        snapshot.preferred_stylesheet_set().map(str::to_owned),
    );
    document.set_referrer_metadata(
        snapshot.referrer_policy().map(str::to_owned),
        snapshot.inherited_referrer_url().map(str::to_owned),
    );
    let original_url = document.url.clone();
    let mut declaration_active = false;
    parser.after_segment(move |doc, first_node| {
        if !declaration_active && doc.url == original_url {
            if let Some(url) = original_url.as_deref() {
                declaration_active = crate::fragment::activate_declared_object(doc, url).is_some();
            }
        }
        restore(doc, first_node);
    });
    *snapshot = document;
    Some(parser)
}
