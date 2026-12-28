//! Indicated HTML fragments and their positions in a rendered page.

use std::collections::HashMap;

use donnatella_dom::{DOCUMENT_NODE, Document, IndicatedPart, NodeId};
use donnatella_layout::{BoxKind, BoxNode};
use donnatella_net::Url;

pub(crate) fn same_document(current: &str, destination: &str) -> bool {
    let without_fragment = |input: &str| {
        let mut url = Url::parse(input).ok()?;
        url.fragment = None;
        Some(url)
    };
    without_fragment(current).is_some_and(|url| without_fragment(destination) == Some(url))
}

pub(crate) fn fragment_changed(previous_url: &str, url: &str) -> bool {
    previous_url.split_once('#').map(|(_, fragment)| fragment)
        != url.split_once('#').map(|(_, fragment)| fragment)
}

pub(crate) fn declared_object(doc: &Document, url: &str) -> Option<NodeId> {
    let (_, fragment) = url.split_once('#')?;
    let IndicatedPart::Element(node) = doc.indicated_part(fragment)? else { return None };
    (doc.is_legacy_object_declaration(node) && doc.is_connected(node)
        && doc.content_attribute(node, "id").is_some_and(|id| !id.is_empty())).then_some(node)
}

pub(crate) fn activate_declared_object(doc: &mut Document, url: &str) -> Option<NodeId> {
    let node = declared_object(doc, url)?;
    doc.activate_object_declaration(node).then_some(node)
}

pub(crate) fn reveal_details(doc: &mut Document, url: &str) -> bool {
    let Some((_, fragment)) = url.split_once('#') else { return false };
    let Some(IndicatedPart::Element(target)) = doc.indicated_part(fragment) else { return false };
    doc.reveal_details_ancestors(target)
}

/// Apply a tab's committed fragment navigation to its live document.
pub(crate) fn commit_tab_fragment(
    engine: &mut donnatella_js::JsEngine,
    previous_url: &str,
    url: &str,
    traversal: bool,
    restored_viewport: Option<[f64; 2]>,
    restored_regions: Option<(&crate::history_regions::ScrollRegions, u64)>,
) -> Option<NodeId> {
    let declaration = {
        let mut doc = engine.host.doc.borrow_mut();
        let declaration = if traversal {
            None
        } else {
            activate_declared_object(&mut doc, url)
                .map(|node| (node, doc.object_resource_revision(node)))
        };
        doc.set_url(Some(url.to_owned()));
        declaration
    };
    let _ = engine.reveal_committed_fragment_ancestors(url, !traversal);
    if traversal {
        let _ = engine.dispatch_popstate();
    }
    if let Some(offset) = restored_viewport {
        engine.sync_viewport_scroll(offset, None);
    }
    if let Some((regions, navigation)) = restored_regions {
        let offsets = regions.resolve(navigation, &engine.host.doc.borrow());
        engine.restore_history_element_scroll(offsets);
    }
    if fragment_changed(previous_url, url) {
        let _ = engine.dispatch_hashchange(previous_url, url);
    }

    // A listener may change the target or replace the object before its load starts.
    declaration.and_then(|(node, revision)| {
        let doc = engine.host.doc.borrow();
        (doc.url.as_deref() == Some(url) && declared_object(&doc, url) == Some(node)
            && doc.object_resource_revision(node) == revision).then_some(node)
    })
}

pub(crate) fn scroll_y(doc: &Document, root: &BoxNode, fragment: &str) -> Option<f64> {
    let IndicatedPart::Element(id) = doc.indicated_part(fragment)? else {
        return Some(0.0);
    };
    fn collect(node: &BoxNode, positions: &mut HashMap<NodeId, f64>) {
        if node.table_cell_fully_collapsed {
            return;
        }
        if !matches!(
            node.kind,
            BoxKind::Inline | BoxKind::Line | BoxKind::AnonymousBlock
        ) {
            if let Some(element) = node.element {
                positions.entry(element).or_insert(node.y);
            }
        }
        for child in &node.children {
            collect(child, positions);
        }
    }
    let mut positions = HashMap::new();
    collect(root, &mut positions);
    if let Some(&y) = positions.get(&id) {
        return Some(y);
    }
    // An empty inline landmark can disappear when the box tree flattens
    // inline elements. Use the next rendered node in document order.
    if doc.has_attribute(id, "hidden") {
        return None;
    }
    let mut pending = vec![DOCUMENT_NODE];
    let mut reached = false;
    while let Some(node) = pending.pop() {
        if reached {
            if let Some(&y) = positions.get(&node) {
                return Some(y);
            }
        }
        reached |= node == id;
        pending.extend(doc.children(node).iter().rev().copied());
    }
    std::iter::successors(doc.parent(id), |&node| doc.parent(node))
        .find_map(|node| positions.get(&node).copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_tab_fragments_fire_trusted_events_with_the_previous_tab_url() {
        let mut doc = donnatella_html::parse("<body><p id=target>Target</p></body>");
        let base = "https://example.test/page?x=1";
        let target = format!("{base}#target");
        // A script assignment can already have updated the live URL.
        doc.set_url(Some(target.clone()));
        let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
        engine.eval(r#"
            let events = [];
            window.onpopstate = () => events.push("pop:" + location.hash);
            window.onhashchange = e => {
                events.push([e.oldURL, e.newURL, location.href, e.isTrusted,
                    e.target === window, !!document.querySelector(":target")].join("|"));
            };
        "#).unwrap();
        commit_tab_fragment(&mut engine, base, &target, false, None, None);
        commit_tab_fragment(&mut engine, &target, &target, false, None, None);
        commit_tab_fragment(&mut engine, &target, base, true, None, None);
        engine.eval(r#"document.body.setAttribute("data-events", events.join(";"))"#).unwrap();
        let doc = engine.host.doc.borrow();
        let actual = doc.get_attribute(doc.body().unwrap(), "data-events").unwrap();
        assert_eq!(actual,
            format!("{base}|{target}|{target}|true|true|true;pop:;{target}|{base}|{base}|true|true|false"));
    }

    #[test]
    fn fragment_reveals_nested_details_except_through_the_first_summary() {
        let mut doc = donnatella_html::parse(
            "<details id=outer><summary><span id=outer-summary>Outer</span></summary>
             <details id=inner><summary><span id=inner-summary>Inner</span></summary>
             <summary id=content>Second summary is content</summary></details></details>",
        );
        doc.set_url(Some("https://example.test/".into()));
        let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
        engine.eval(r#"
            const outer = document.getElementById("outer");
            const inner = document.getElementById("inner");
            let events = [];
            addEventListener("hashchange", () => events.push([location.hash, outer.open, inner.open].join(":")));
            for (const d of [inner, outer]) {
                d.addEventListener("toggle", e => events.push([d.id, e.oldState, e.newState, e.isTrusted].join(":")));
            }
        "#).unwrap();
        let base = "https://example.test/";
        let outer_summary = format!("{base}#outer-summary");
        let inner_summary = format!("{base}#inner-summary");
        let content = format!("{base}#content");
        commit_tab_fragment(&mut engine, base, &outer_summary, false, None, None);
        commit_tab_fragment(&mut engine, &outer_summary, &inner_summary, false, None, None);
        commit_tab_fragment(&mut engine, &inner_summary, &content, false, None, None);
        crate::page_runtime::LiveForms::default().apply(&mut engine, &crate::form_state::FormState::default());
        engine.pump_timers().unwrap();
        let events = engine.eval("events.join(',')").unwrap().as_string().unwrap().to_std_string_escaped();
        assert_eq!(events, "#outer-summary:false:false,#inner-summary:true:false,#content:true:true,outer:closed:open:true,inner:closed:open:true");
    }

    #[test]
    fn fragment_dispatches_beforematch_before_removing_each_hidden_attribute() {
        let mut doc = donnatella_html::parse_document(
            "<div id=outer hidden=until-found><details id=disclosure><summary>Summary</summary>
             <div id=inner hidden=UNTIL-FOUND><span id=target>Target</span></div></details></div>",
        );
        let url = "https://example.test/";
        doc.set_url(Some(url.into()));
        let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
        engine.eval(r#"
            const outer = document.getElementById("outer");
            const inner = document.getElementById("inner");
            const disclosure = document.getElementById("disclosure");
            const probe = document.createElement("div");
            probe.hidden = "UNTIL-FOUND";
            if (probe.hidden !== "until-found" || probe.getAttribute("hidden") !== "until-found") throw Error("hidden setter");
            probe.hidden = true;
            if (probe.hidden !== true || probe.getAttribute("hidden") !== "") throw Error("hidden boolean setter");
            probe.hidden = false;
            if (probe.hidden !== false || probe.hasAttribute("hidden")) throw Error("hidden removal");
            const events = [];
            outer.onbeforematch = event => {
                if (Object.getPrototypeOf(event) !== Event.prototype || event.composed) throw Error("beforematch event interface");
                events.push([event.target.id, inner.hidden, outer.hidden, disclosure.open,
                    event.isTrusted, event.bubbles, event.cancelable].join(":"));
            };
            addEventListener("hashchange", () => events.push([inner.hidden, outer.hidden, disclosure.open].join(":")));
        "#).unwrap();
        commit_tab_fragment(&mut engine, url, "https://example.test/#target", false, None, None);
        let events = engine.eval("events.join(',')").unwrap().as_string().unwrap().to_std_string_escaped();
        assert_eq!(events, "inner:until-found:until-found:false:true:true:false,outer:false:until-found:true:true:true:false,false:false:true");
    }

    #[test]
    fn committed_script_fragment_does_not_retry_an_aborted_reveal() {
        let mut doc = donnatella_html::parse_document(
            "<details id=outer><div id=parent hidden=until-found>
             <div id=inner hidden=until-found><span id=target>Target</span></div></div></details>",
        );
        let url = "https://example.test/";
        let destination = "https://example.test/#target";
        doc.set_url(Some(url.into()));
        let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
        engine.eval(r#"
            const outer = document.getElementById("outer");
            const container = document.getElementById("parent");
            const inner = document.getElementById("inner");
            let matches = [];
            container.onbeforematch = event => matches.push(event.target.id);
            inner.onbeforematch = () => { inner.hidden = true; };
            location.hash = "target";
        "#).unwrap();
        assert!(engine.take_navigation_request().is_some());
        commit_tab_fragment(&mut engine, url, destination, false, None, None);
        let observed = engine.eval(r#"[matches.join(','), inner.hidden, container.hidden, outer.open].join(':')"#)
            .unwrap().as_string().unwrap().to_std_string_escaped();
        assert_eq!(observed, "inner:true:until-found:false");
    }

    #[test]
    fn intervening_fragment_traversal_clears_a_scripted_reveal() {
        let url = "https://example.test/";
        let destination = "https://example.test/#target";
        let mut doc = donnatella_html::parse_document("<div id=target hidden=until-found>Target</div>");
        doc.set_url(Some(url.into()));
        let mut engine = donnatella_js::JsEngine::new(doc).unwrap();
        engine.eval(r#"
            location.hash = "target";
            document.getElementById("target").hidden = "until-found";
        "#).unwrap();
        assert!(engine.take_navigation_request().is_some());
        commit_tab_fragment(&mut engine, destination, url, true, None, None);
        commit_tab_fragment(&mut engine, url, destination, false, None, None);
        let target = engine.host.doc.borrow().get_element_by_id("target").unwrap();
        assert!(!engine.host.doc.borrow().has_attribute(target, "hidden"));
    }

    #[test]
    fn indicated_fragment_prioritizes_exact_ids_and_supports_legacy_names() {
        let doc = donnatella_html::parse(
            "<a name=example></a><p id=example>chosen</p><a id=legacy name=legacy></a>
             <p id='résumé'>accented</p><p id='r%C3%A9sum%C3%A9'>literal</p><p id='bad�'>bytes</p>",
        );
        let id = |name| Some(IndicatedPart::Element(doc.get_element_by_id(name).unwrap()));
        assert_eq!(doc.indicated_part("example"), id("example"));
        assert_eq!(doc.indicated_part("legacy"), id("legacy"));
        assert_eq!(
            doc.indicated_part("r%C3%A9sum%C3%A9"),
            id("r%C3%A9sum%C3%A9")
        );
        assert_eq!(doc.indicated_part("r%c3%a9sum%c3%a9"), id("résumé"));
        assert_eq!(doc.indicated_part("bad%FF"), id("bad�"));
        assert_eq!(doc.indicated_part("LEGACY"), None);
        assert_eq!(doc.indicated_part("%54op"), Some(IndicatedPart::Top));
        assert_eq!(doc.indicated_part(""), Some(IndicatedPart::Top));
    }

    #[test]
    fn empty_named_inline_anchor_scrolls_to_its_layout_position() {
        let doc = donnatella_html::parse(
            "<div style='height:600px'>Before</div><a name='legacy'></a><p>After</p>",
        );
        let tree =
            donnatella_layout::build_and_layout(&doc, "", 600.0, &donnatella_layout::MockMetrics);
        assert!(scroll_y(&doc, &tree.root, "legacy").unwrap() >= 600.0);
        assert_eq!(scroll_y(&doc, &tree.root, "missing"), None);
    }
}
