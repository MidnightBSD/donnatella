//! Dispatch native input in the retained live document beneath an embedded slot.

use std::sync::Arc;
use std::time::Instant;

use donnatella_dom::NodeId;
use donnatella_js::{DomHost, JsEngine, NavigationInitiator, NavigationRequest};

use crate::child_events::{Action, Effect, ExternalNavigation, NestedPicker, NestedTarget};
use crate::embedded::{self, LiveHop};
use crate::frame_scroll::WheelInput;
use crate::{ControlAction, Submission};

use super::{Child, ChildDocuments, Navigation};

pub(crate) struct InputResult {
    pub(crate) focus: Option<Option<NodeId>>,
    pub(crate) dirty: bool,
    pub(crate) picker: Option<NestedPicker>,
    pub(crate) cursor: Option<(u64, Option<crate::cursor::ResolvedCursor>)>,
    pub(crate) external: Option<ExternalNavigation>,
    pub(crate) wheel: Option<WheelInput>,
}

impl ChildDocuments {
    pub(crate) fn interact_nested(
        &mut self,
        target: &NestedTarget,
        action: Action,
        input_time: Instant,
        agent: &mut JsEngine,
    ) -> Option<InputResult> {
        let outer = self.slots.get_mut(&target.outer.source.node())?;
        if !Arc::ptr_eq(&outer.token, &target.outer.token) {
            return None;
        }
        let host = agent.host.clone();
        let root_current = || {
            let doc = host.doc.borrow();
            let node = target.outer.source.node();
            target.outer.host.resolve(&doc) == Some(node)
                && embedded::EmbeddedKind::of(&doc, node).map(|kind| kind.revision(&doc, node))
                    == target.outer_resource
                && doc.dialog_allows_interaction(node)
                && crate::form_state::disclosure_visible(&doc, node)
        };
        if !root_current() {
            return None;
        }
        let (action, offsets) = match action {
            Action::FocusReveal { node, offsets } if offsets.len() == target.path.len() =>
                (Action::Focus(Some(node)), Some(offsets)),
            Action::FocusReveal { .. } => return None,
            other => (other, None),
        };
        let viewport = matches!(&action, Action::CssWheel { .. })
            && crate::scrolling_enabled(&host.doc.borrow(), target.outer.source.node());
        interact_in_child(
            outer,
            &target.path,
            action,
            offsets.as_deref(),
            input_time,
            agent,
            viewport,
            &root_current,
        )
    }
}

fn interact_in_child(
    containing: &mut Child,
    path: &[LiveHop],
    mut action: Action,
    offsets: Option<&[[f64; 2]]>,
    input_time: Instant,
    agent: &mut JsEngine,
    containing_viewport: bool,
    ancestors_current: &dyn Fn() -> bool,
) -> Option<InputResult> {
    let (hop, remaining) = path.split_first()?;
    containing
        .document
        .with_engine(Some(agent), |engine| {
            let host = engine.host.clone();
            let current = {
                let doc = host.doc.borrow();
                hop.matches(&doc) && containing.nested_navigation.current(&doc, hop.node)
            };
            if !current {
                return None;
            }
            let route_current = || ancestors_current() && hop.matches(&host.doc.borrow());
            let context_name = containing.nested_navigation.context_name(&host.doc.borrow(), hop.node).map(str::to_owned);
            let children = &mut containing.embedded_objects;
            let leaf = children.slots.get_mut(&hop.node)?;
            if !Arc::ptr_eq(&leaf.token, &hop.token) {
                return None;
            }
            let child_viewport = matches!(&action, Action::CssWheel { .. })
                && crate::scrolling_enabled(&host.doc.borrow(), hop.node);
            if !remaining.is_empty() {
                let mut result = interact_in_child(
                    leaf, remaining, action, offsets.map(|offsets| &offsets[1..]),
                    input_time, engine, child_viewport, &route_current,
                )?;
                if route_current() && Arc::ptr_eq(&leaf.token, &hop.token) {
                    result.dirty |= apply_reveal(leaf, offsets.and_then(|offsets| offsets.first()).copied(), engine);
                    result.dirty |= scroll_enclosing_document(engine, hop.node, containing_viewport, &mut result.wheel);
                } else {
                    result.external = None;
                    result.wheel = None;
                }
                return Some(result);
            }

            if let Action::CssWheel { viewport: Some(enabled), .. } = &mut action {
                *enabled &= child_viewport;
            }
            let viewport_changed = match &action {
                Action::TextDrag { id, viewport: Some(offset), .. } => {
                    if !route_current() || !crate::scrolling_enabled(&host.doc.borrow(), hop.node) {
                        return None;
                    }
                    move_child_viewport(leaf, *offset, engine, Some(*id))?
                }
                _ => false,
            };

            // Capture a native default in the leaf realm after its listeners. The
            // containing resource may have changed while those listeners ran.
            let datalist_key = match &action {
                Action::Key { node, key, .. } => {
                    let initial = match *key {
                        gtk4::gdk::Key::Down => Some(0),
                        gtk4::gdk::Key::Up => Some(usize::MAX),
                        _ => None,
                    };
                    Some((*node, initial))
                }
                _ => None,
            };
            let (mut result, request, targeted_get, native_link, focused, leaf_stamp) =
                leaf.document.with_engine(Some(engine), |leaf_engine| {
                    let result = leaf.events.interact_at(leaf_engine, action, input_time);
                    let request = default_request(
                        &result.effect,
                        &leaf_engine.host,
                        leaf_engine.navigation_initiator(),
                        &leaf.security_url,
                        leaf.scripts.forms_allowed,
                        context_name.as_deref(),
                    );
                    let mut native_link = None;
                    let targeted_get = request.is_none().then(|| {
                        let (url, target) = navigation_destination(
                            &result.effect, &leaf_engine.host, leaf.scripts.forms_allowed,
                        )?;
                        if matches!(&result.effect, Effect::Link(_) | Effect::ServerMap { .. }) {
                            native_link = external_link(
                                &url, target.as_deref(), hop.node,
                                if leaf_engine.allows_local_files() { &leaf.security_url } else { "about:blank" },
                                leaf.scripts.link_policy, leaf_engine.host.has_transient_activation(),
                            );
                        }
                        let target = target.filter(|name| {
                            name.eq_ignore_ascii_case("_parent")
                                || super::nested_targets::is_other_context_name(name, context_name.as_deref())
                        })?;
                        let form_policy = form_navigation_policy(&result.effect).cloned();
                        Some(ControlAction::Navigate { request: Submission::Get { url, form_policy }, target: Some(target), user_activation: false })
                    }).flatten();
                    (result, request, targeted_get, native_link, leaf_engine.focused_node(), leaf_engine.host.validation_stamp())
                })?;
            let mut output = leaf.take_history_output(Some(engine));
            if !route_current() {
                return Some(InputResult {
                    focus: Some(None),
                    dirty: true,
                    picker: None,
                    cursor: None,
                    external: None,
                    wheel: None,
                });
            }

            let revealed = apply_reveal(leaf, offsets.and_then(|offsets| offsets.first()).copied(), engine);
            // An explicit Location write or scripted action takes precedence.
            let mut picker = None;
            let mut fragment_changed = false;
            let mut external = None;
            let mut wheel = None;
            if output.request.is_none() {
                let scripted = output.action.is_some();
                let mut effect = output.action.take().map_or_else(
                    || std::mem::replace(&mut result.effect, Effect::None),
                    Effect::Control,
                );
                let form_policy = form_navigation_policy(&effect).cloned();
                match effect {
                    Effect::CssWheel(remainder) => wheel = remainder,
                    Effect::Control(ControlAction::FollowLink(ref scripted_link))
                        if external_destination(scripted_link.target.as_deref()).is_some() =>
                    {
                        external = scripted_external_link(
                            scripted_link, hop.node, &leaf.security_url, leaf.scripts.link_policy,
                        );
                    }
                    Effect::Control(action @ (ControlAction::FollowLink(_) | ControlAction::Navigate { .. }))
                        if scripted =>
                    {
                        output.action = Some(action);
                    }
                    Effect::Control(action @ ControlAction::Navigate { request: Submission::Post { .. }, .. }) => {
                        output.action = Some(action);
                    }
                    Effect::Control(action @ ControlAction::Navigate { .. })
                        if matches!(&action, ControlAction::Navigate { target, .. }
                            if external_destination(target.as_deref()).is_some()) =>
                    {
                        output.action = Some(action);
                    }
                    Effect::NestedFragment(fragment) => {
                        fragment_changed = leaf.navigate_static_fragment(&fragment, Some(engine));
                    }
                    _ => {
                        picker = if let Effect::Control(ControlAction::Validation { node }) = &effect {
                            let (revision, document, stamp) = output.validation_snapshot.take()
                                .unwrap_or_else(|| (result.revision, result.document.clone(), leaf_stamp));
                            Some(NestedPicker::Validation { node: *node, revision, document, stamp })
                        } else { take_picker(&mut effect) }.or_else(|| {
                            let (node, initial, require_focus) = match effect {
                                Effect::Control(ControlAction::Suggestions { node })
                                    if scripted =>
                                {
                                    (node, None, false)
                                }
                                Effect::Control(ControlAction::Suggestions { node }) => {
                                    (node, datalist_key.and_then(|(_, initial)| initial), true)
                                }
                                _ if !scripted && result.suggest => {
                                    let (node, initial) = datalist_key?;
                                    (node, initial, true)
                                }
                                _ => return None,
                            };
                            if require_focus && focused != Some(node) {
                                return None;
                            }
                            let doc = &result.document;
                            if !(crate::child_events::PickerControl::Datalist { node })
                                .is_current(doc)
                            {
                                return None;
                            }
                            let current = result.forms.current_value(doc, node);
                            let suggestions = crate::datalist::suggestions(doc, node, &current);
                            Some(NestedPicker::Datalist {
                                node,
                                suggestions,
                                initial,
                                require_focus,
                            })
                        });
                        if !scripted {
                            output.action = targeted_get;
                            external = native_link;
                            if request.is_some() {
                                output.refresh_referrer = form_policy
                                    .map(crate::refresh_referrer::RefreshReferrer::for_form);
                            }
                            output.request = request;
                        }
                    }
                }
            }
            let doc = host.doc.borrow().clone();
            let _csp = crate::DocumentPolicy::with_csp(&doc.policy);
            let fetch = |url: &str| {
                if !embedded::allowed_from(&containing.security_url, url) {
                    return None;
                }
                let response = crate::fetch_kind(url, embedded::navigation_directive(&doc, hop.node))?;
                let response = embedded::EmbeddedResponse::from_fetch(response, "text/html");
                embedded::allowed_from(&containing.security_url, &response.url).then_some(response)
            };
            let live_name = engine.frame_target_name();
            let changed = containing.nested_navigation.apply_outputs(
                children,
                &doc,
                &containing.security_url,
                live_name.as_deref().or(containing.context_name.as_deref()),
                &fetch,
                [Navigation {
                    node: hop.node,
                    token: hop.token.clone(),
                    output,
                }],
                Some(engine),
            );
            let current = route_current() && children.slots.get(&hop.node)
                .is_some_and(|child| Arc::ptr_eq(&child.token, &hop.token));
            let enclosing_moved = current && scroll_enclosing_document(engine, hop.node, containing_viewport, &mut wheel);
            Some(InputResult {
                focus: result.focus,
                dirty: result.dirty || changed || revealed || fragment_changed || viewport_changed || enclosing_moved,
                picker: picker.filter(|picker| picker.control().is_current(&result.document)),
                cursor: result.cursor.filter(|_| current),
                external: external.filter(|_| current),
                wheel: wheel.filter(|_| current),
            })
        })
        .flatten()
}

fn scroll_enclosing_document(
    engine: &JsEngine, iframe: NodeId, viewport: bool, wheel: &mut Option<WheelInput>,
) -> bool {
    let Some(before) = *wheel else { return false };
    // The embedding element anchors the chain even if the child just scrolled
    // out from under the original pointer coordinates.
    *wheel = engine.scroll_child_wheel(iframe, before.delta, Some(viewport), before.discrete)
        .map(|delta| WheelInput { delta, ..before });
    wheel.as_ref().is_none_or(|wheel| wheel.delta != before.delta)
}

pub(super) fn external_destination(target: Option<&str>) -> Option<crate::frames::Target> {
    use crate::frames::Target;
    let target = target?;
    if target.eq_ignore_ascii_case("_top") {
        Some(Target::Top)
    } else if target.eq_ignore_ascii_case("_blank") {
        Some(Target::New(None))
    } else {
        None
    }
}

pub(super) fn scripted_external_link(
    link: &crate::page_runtime::ScriptedLink, source: NodeId, security_url: &str,
    policy: crate::page_runtime::LinkPolicy,
) -> Option<ExternalNavigation> {
    external_link(
        &link.url, link.target.as_deref(), source, security_url,
        policy.intersect(link.policy), link.user_activation,
    )
}

fn external_link(
    url: &str, target: Option<&str>, source: NodeId, security_url: &str,
    policy: crate::page_runtime::LinkPolicy, user_activation: bool,
) -> Option<ExternalNavigation> {
    let destination = permitted_external_destination(url, target, source, security_url, policy, user_activation)?;
    Some(ExternalNavigation { request: Submission::Get { form_policy: None, url: url.to_owned() }, destination, policy })
}

pub(super) fn external_form(
    request: Submission, target: Option<&str>, source: NodeId, security_url: &str,
    scripts: super::ScriptSettings, user_activation: bool,
) -> Option<ExternalNavigation> {
    if !scripts.forms_allowed { return None; }
    let destination = permitted_external_destination(
        request.url(), target, source, security_url, scripts.link_policy, user_activation,
    )?;
    Some(ExternalNavigation { request, destination, policy: scripts.link_policy })
}

fn permitted_external_destination(
    url: &str, target: Option<&str>, source: NodeId, security_url: &str,
    policy: crate::page_runtime::LinkPolicy, user_activation: bool,
) -> Option<crate::frames::Target> {
    let destination = external_destination(target)?;
    (policy.permits(source, &destination, user_activation)
        && embedded::allowed_from(security_url, url)).then_some(destination)
}

fn apply_reveal(child: &mut Child, offset: Option<[f64; 2]>, agent: &mut JsEngine) -> bool {
    offset.and_then(|offset| move_child_viewport(child, offset, agent, None)).unwrap_or(false)
}

/// The worker retains a nested viewport offset so the next render restores
/// it. Validate the original capture again before accepting an offset that
/// was calculated on the main thread from the presented geometry.
fn move_child_viewport(
    child: &mut Child, offset: [f64; 2], agent: &mut JsEngine, drag: Option<u64>,
) -> Option<bool> {
    let changed = child.viewport_offset != Some(offset);
    if !changed && drag.is_none() { return Some(false); }
    child.document.with_engine(Some(agent), |engine| {
        if engine.requested_viewport_scroll().is_some()
            || drag.is_some_and(|id| !child.events.text_drag_is_current(engine, id))
        {
            return None;
        }
        if changed { engine.sync_viewport_scroll(offset, None); }
        Some(())
    }).flatten()?;
    if changed { child.viewport_offset = Some(offset); }
    Some(changed)
}

fn take_picker(effect: &mut Effect) -> Option<NestedPicker> {
    match effect {
        Effect::Control(ControlAction::Select {
            node,
            choices,
            multiple,
            ..
        }) => Some(NestedPicker::Select {
            node: *node,
            choices: std::mem::take(choices),
            multiple: *multiple,
        }),
        Effect::Control(ControlAction::ColorPicker { node, color, alpha }) => {
            Some(NestedPicker::Color {
                node: *node,
                color: *color,
                alpha: *alpha,
            })
        }
        Effect::Control(ControlAction::Upload {
            node,
            accept,
            multiple,
        }) => Some(NestedPicker::Files {
            node: *node,
            accept: accept.take(),
            multiple: *multiple,
        }),
        Effect::Control(ControlAction::TemporalPicker { node, kind, value }) => {
            Some(NestedPicker::Temporal {
                node: *node,
                kind: *kind,
                value: std::mem::take(value),
            })
        }
        _ => None,
    }
}

pub(super) fn default_request(
    effect: &Effect,
    host: &DomHost,
    initiator: NavigationInitiator,
    security_url: &str,
    forms_allowed: bool,
    context_name: Option<&str>,
) -> Option<NavigationRequest> {
    request_for_target(effect, host, initiator, security_url, forms_allowed, |target| {
        targets_current_context(target, context_name)
    })
}

pub(super) fn parent_request(
    effect: &Effect, host: &DomHost, initiator: NavigationInitiator, security_url: &str,
    forms_allowed: bool, link_policy: crate::page_runtime::LinkPolicy,
    source_name: Option<&str>, parent_name: Option<&str>,
) -> Option<NavigationRequest> {
    if link_policy != crate::page_runtime::LinkPolicy::Unrestricted { return None; }
    request_for_target(effect, host, initiator, security_url, forms_allowed, |target| {
        super::nested_targets::targets_parent_context(target, source_name, parent_name)
    })
}

fn request_for_target(
    effect: &Effect, host: &DomHost, initiator: NavigationInitiator, security_url: &str,
    forms_allowed: bool, matches_target: impl FnOnce(Option<&str>) -> bool,
) -> Option<NavigationRequest> {
    let (url, target) = navigation_destination(effect, host, forms_allowed)?;
    if !matches_target(target.as_deref()) || !embedded::allowed_from(security_url, &url) {
        return None;
    }
    Some(NavigationRequest::Load {
        initiator: embedded::is_about_blank(&url).then_some(initiator),
        url,
        replace: false,
    })
}

pub(super) fn form_navigation_policy(effect: &Effect) -> Option<&std::sync::Arc<donnatella_dom::Policy>> {
    match effect {
        Effect::Control(ControlAction::Navigate { request, .. }) => request.form_policy(),
        _ => None,
    }
}

fn navigation_destination(effect: &Effect, host: &DomHost, forms_allowed: bool) -> Option<(String, Option<String>)> {
    Some(match effect {
        Effect::Link(hit) | Effect::ServerMap { image: hit, .. } => {
            let doc = host.doc.borrow();
            let link = std::iter::successors(Some(*hit), |&node| doc.parent(node))
                .find(|&node| crate::link_focus::is_link(&doc, node))?;
            if doc.content_attribute(link, "download").is_some() {
                return None;
            }
            let (mut url, target) = embedded::link_for_hit(&doc, *hit)?;
            if let Effect::ServerMap { suffix, .. } = effect { url.push_str(suffix); }
            (url, target)
        }
        Effect::Control(ControlAction::FollowLink(link)) => (link.url.clone(), link.target.clone()),
        Effect::Control(ControlAction::Navigate {
            request: Submission::Get { url, .. },
            target,
            ..
        }) if forms_allowed => (url.clone(), target.clone()),
        _ => return None,
    })
}

/// The current context is searched before other browsing context subtrees.
pub(super) fn current_context_name(doc: &donnatella_dom::Document, owner: NodeId) -> Option<String> {
    crate::frames::slot_name(doc, owner).filter(|name| !name.is_empty() && !name.starts_with('_'))
}

pub(super) fn targets_current_context(target: Option<&str>, context_name: Option<&str>) -> bool {
    target.is_none_or(|target| target.is_empty() || target.eq_ignore_ascii_case("_self")
        || !target.starts_with('_') && context_name == Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enclosing_iframe_css_scrollport_precedes_its_viewport() {
        let doc = donnatella_html::parse(r#"
            <!doctype html><style>
              body { margin:0; height:420px }
              #outer { overflow:auto; width:200px; height:100px }
              iframe { display:block; height:100px; width:150px; border:0 }
            </style>
            <div id=outer><iframe id=child></iframe><div style="height:30px"></div></div>
        "#);
        let iframe = doc.get_element_by_id("child").unwrap();
        let mut engine = JsEngine::new(doc).unwrap();
        engine.set_viewport(260.0, Some(220.0));
        let mut delta = Some(WheelInput { delta: [0.0, 48.0], discrete: true });
        assert!(scroll_enclosing_document(&engine, iframe, false, &mut delta));
        assert_eq!(delta.map(|wheel| wheel.delta), Some([0.0, 18.0]));
        assert!(engine.eval("document.getElementById('outer').scrollTop === 30 && scrollY === 0").unwrap().to_boolean());
        assert!(scroll_enclosing_document(&engine, iframe, true, &mut delta));
        assert!(delta.is_none());
        assert!(engine.eval("scrollY === 18").unwrap().to_boolean());
    }

    use crate::child_events::{RangePress, Target};
    use crate::child_runtime::{ScriptSettings, Source};
    use crate::frames::{Focus, FrameSlot, InlineTarget};

    #[test]
    fn nested_own_name_is_case_sensitive_and_precedes_other_contexts() {
        let mut doc = donnatella_html::parse("<object id=a name=content></object><embed id=b name=other>");
        let object = doc.get_element_by_id("a").unwrap();
        let embed = doc.get_element_by_id("b").unwrap();
        let name = current_context_name(&doc, object);
        assert_eq!(name.as_deref(), Some("content"));
        assert!(targets_current_context(Some("content"), name.as_deref()));
        assert!(targets_current_context(Some("_SeLf"), name.as_deref()));
        assert!(!targets_current_context(Some("Content"), name.as_deref()));
        assert!(!targets_current_context(Some("_parent"), name.as_deref()));
        doc.set_attribute(embed, "name", "content");
        assert_eq!(current_context_name(&doc, object).as_deref(), Some("content"));
        assert!(targets_current_context(Some("content"), current_context_name(&doc, object).as_deref()));
    }

    #[test]
    fn parent_get_requires_parent_target_and_unrestricted_sandbox() {
        let mut doc = donnatella_html::parse("<a id=a href='/next' target='_parent'>link</a>");
        doc.set_url(Some("https://example.test/child".into()));
        let link = doc.get_element_by_id("a").unwrap();
        let engine = JsEngine::new(doc).unwrap();
        let effect = Effect::Link(link);
        let request = |policy| parent_request(&effect, &engine.host, engine.navigation_initiator(),
            "https://example.test/child", true, policy, None, None);
        assert!(matches!(request(crate::page_runtime::LinkPolicy::Unrestricted),
            Some(NavigationRequest::Load { url, .. }) if url == "https://example.test/next"));
        assert!(request(crate::page_runtime::LinkPolicy::from_sandbox(Some("allow-scripts allow-forms"))).is_none());
        engine.host.doc.borrow_mut().set_attribute(link, "target", "_top");
        assert!(request(crate::page_runtime::LinkPolicy::Unrestricted).is_none());
    }

    #[test]
    fn nested_server_map_uses_live_href_and_self_target_policy() {
        let mut doc = donnatella_html::parse("<a id=a href='/new'><img id=i ismap></a>");
        doc.set_url(Some("https://example.test/child".into()));
        let image = doc.get_element_by_id("i").unwrap();
        let anchor = doc.get_element_by_id("a").unwrap();
        let engine = JsEngine::new(doc).unwrap();
        let effect = Effect::ServerMap { image, suffix: "?42,18".into() };
        let request = || default_request(&effect, &engine.host, engine.navigation_initiator(), "https://example.test/child", true, None);
        assert!(matches!(request(), Some(NavigationRequest::Load { url, .. }) if url == "https://example.test/new?42,18"));
        engine.host.doc.borrow_mut().set_attribute(anchor, "target", "_top");
        assert!(request().is_none());
    }

    #[test]
    fn external_nested_links_use_the_effective_sandbox_and_activation() {
        use crate::frames::Target;
        use crate::page_runtime::LinkPolicy;

        let url = "https://example.test/next";
        let activation = LinkPolicy::from_sandbox(Some("allow-scripts allow-top-navigation-by-user-activation"));
        let unrestricted = LinkPolicy::Unrestricted;
        let denied = LinkPolicy::from_sandbox(Some("allow-scripts"));
        let popup = LinkPolicy::from_sandbox(Some("allow-scripts allow-popups allow-popups-to-escape-sandbox"));
        let resolve = |target, policy, active| {
            external_link(url, Some(target), donnatella_dom::DOCUMENT_NODE, url, policy, active)
                .map(|link| link.destination)
        };
        assert_eq!(resolve("_ToP", activation, true), Some(Target::Top));
        assert_eq!(resolve("_top", activation, false), None);
        assert_eq!(resolve("_top", denied.intersect(activation), true), None);
        assert_eq!(resolve("_blank", popup, true), Some(Target::New(None)));
        assert_eq!(resolve("_blank", denied.intersect(popup), true), None);
        assert_eq!(resolve("_parent", unrestricted, true), None);
        assert_eq!(resolve("named", unrestricted, true), None);
    }

    #[test]
    fn external_nested_forms_preserve_post_and_enforce_submission_policy() {
        use crate::frames::Target;
        use crate::page_runtime::LinkPolicy;

        let security_url = "https://example.test/form";
        let post = || Submission::Post {
            form_policy: None,
            url: "https://example.test/receiver".to_owned(),
            content_type: "application/x-www-form-urlencoded".to_owned(),
            body: b"kind=form".to_vec(),
        };
        let activation_policy = LinkPolicy::from_sandbox(Some(
            "allow-scripts allow-forms allow-top-navigation-by-user-activation",
        ));
        let escaping_popup = LinkPolicy::from_sandbox(Some(
            "allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox",
        ));
        let resolve = |target, forms_allowed, link_policy, user_activation| {
            let scripts = super::super::ScriptSettings {
                enabled: true,
                opaque_origin: true,
                forms_allowed,
                meta_refresh_allowed: false,
                link_policy,
            };
            external_form(post(), Some(target), donnatella_dom::DOCUMENT_NODE,
                security_url, scripts, user_activation)
        };
        let top = resolve("_tOp", true, activation_policy, true).unwrap();
        assert_eq!(top.destination, Target::Top);
        assert_eq!(top.request, post());
        let popup = resolve("_blank", true, escaping_popup, false).unwrap();
        assert_eq!(popup.destination, Target::New(None));
        assert_eq!(popup.request, post());

        let denied = LinkPolicy::from_sandbox(Some("allow-scripts allow-forms"));
        let sandboxed_popup = LinkPolicy::from_sandbox(Some("allow-scripts allow-forms allow-popups"));
        assert!(resolve("_top", true, activation_policy, false).is_none());
        assert!(resolve("_top", false, activation_policy, true).is_none());
        assert!(resolve("_top", true, denied.intersect(activation_policy), true).is_none());
        assert!(resolve("_blank", false, escaping_popup, true).is_none());
        let inherited = resolve("_blank", true, sandboxed_popup, true).unwrap();
        assert_eq!(inherited.destination, Target::New(None));
        assert!(inherited.policy.popup_sandbox().is_some());
        assert!(resolve("named", true, LinkPolicy::Unrestricted, true).is_none());
    }

    #[test]
    fn sandboxed_nested_fragments_scroll_and_activate_declarations() {
        // Nested rendering and Boa's debug-build parser need more stack than
        // the default test thread provides. Browser page workers already
        // run with a larger stack.
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(verify_sandboxed_nested_fragments)
            .unwrap()
            .join()
            .unwrap();
    }

    fn verify_sandboxed_nested_fragments() {
        let root_url = "https://example.test/";
        let preview_url = "https://example.test/preview";
        for (tag, attr, xhtml) in [("object", "data", false), ("embed", "src", true)] {
            let mut root = donnatella_html::parse("<iframe id=outer></iframe>");
            root.set_url(Some(root_url.into()));
            let frame = root.get_element_by_id("outer").unwrap();
            let host = InlineTarget::from_document(&root, frame).unwrap();
            let mut engine = JsEngine::new(root).unwrap();
            let fetched = std::cell::Cell::new(0);
            let markup = r##"<body>
                <a id="jump" href="#section">Jump</a><div style="height:200px"></div>
                <div id="section"><a id="show" href="#declared">Activate</a></div>
                <object id="declared" declare="declare" data="/instance" width="80" height="35"></object>
                <div style="height:200px"></div></body>"##;
            let preview = if xhtml {
                format!(r#"<html xmlns="http://www.w3.org/1999/xhtml">{markup}</html>"#)
            } else {
                format!(
                    r#"<!doctype html public "-//W3C//DTD HTML 4.01 Transitional//EN">{markup}"#
                )
            };
            let fetch = |url: &str| {
                let (mime, html) = match url.strip_prefix(root_url).unwrap() {
                    "outer" => (
                        "text/html",
                        format!("<{tag} id=owner {attr}=/live width=300 height=160></{tag}>"),
                    ),
                    "live" => (
                        "text/html",
                        r#"<iframe id=wrapper sandbox=allow-same-origin width=260 height=140 src=/wrapper
                              onload="listenForJump(this)"></iframe>
                            <script>
                            function listenForJump(wrapper) {
                                const preview = wrapper.contentDocument.getElementById('preview');
                                const jump = preview.contentDocument.getElementById('jump');
                                jump.addEventListener('click', event => event.preventDefault(), {once:true});
                            }
                            </script>"#
                            .to_owned(),
                    ),
                    "wrapper" => (
                        "text/html",
                        "<iframe id=preview width=230 height=120 src=/preview></iframe>".into(),
                    ),
                    "preview" => (
                        if xhtml {
                            "application/xhtml+xml"
                        } else {
                            "text/html"
                        },
                        preview.clone(),
                    ),
                    "instance" => {
                        fetched.set(fetched.get() + 1);
                        ("text/html", "<p id=loaded>Loaded declaration</p>".into())
                    }
                    _ => panic!("unexpected document request {url}"),
                };
                Some(embedded::EmbeddedResponse {
                    policy: Default::default(),
                    status: 200,
                    url: url.to_owned(),
                    content_type: mime.into(),
                    body: html.into_bytes(),
                    refresh_header: None,
                    default_style: None, referrer_policy: None, image_preloads: Default::default(),
                })
            };
            let render = |children: &mut ChildDocuments, engine: &mut JsEngine| {
                children
                    .render_with_agent(
                        frame,
                        0,
                        None,
                        Source::Url("https://example.test/outer"),
                        root_url,
                        None,
                        ScriptSettings::for_frame(true, None),
                        [350, 210],
                        (None, None),
                        &fetch,
                        &|_| None,
                        Some(engine),
                    )
                    .unwrap()
            };
            let mut children = ChildDocuments::default();
            let first = render(&mut children, &mut engine);
            let owner = first.document.get_element_by_id("owner").unwrap();
            let wrapper = first.nested[&owner].document.get_element_by_id("wrapper").unwrap();
            let iframe = first.nested[&owner].nested[&wrapper].document.get_element_by_id("preview").unwrap();
            let make_click = |snapshot: &embedded::EmbeddedDocument, link: &str| {
                let live = &snapshot.nested[&owner];
                let wrapper_doc = &live.nested[&wrapper];
                let preview = &wrapper_doc.nested[&iframe];
                let node = preview.document.get_element_by_id(link).unwrap();
                let rect =
                    crate::link_focus::fragments(&preview.document, &preview.tree.root)[&node][0];
                let local = preview
                    .point_to_parent(
                        &wrapper_doc.tree,
                        iframe,
                        [rect.0 + rect.2 / 2.0, rect.1 + rect.3 / 2.0],
                    )
                    .unwrap();
                let local = wrapper_doc.point_to_parent(&live.tree, wrapper, local).unwrap();
                let point = live.point_to_parent(&snapshot.tree, owner, local).unwrap();
                let hit = embedded::live_nested_hit(
                    &snapshot.document,
                    &snapshot.tree,
                    &snapshot.nested,
                    owner,
                    point,
                )
                .unwrap();
                assert!(hit.node == node || hit.document.document.parent(hit.node) == Some(node));
                let target = NestedTarget {
                    outer: Target {
                        source: Focus::Inline(frame),
                        host: host.clone(),
                        token: snapshot.document_token.clone(),
                    },
                    path: hit.path,
                    outer_resource: None,
                };
                (target, hit.node)
            };
            let action = |hit| Action::Click {
                input: donnatella_js::PointerClick::default(),
                hit,
                focus: None,
                coordinates: (0, 0),
                range: None,
                nested_fragment: None,
                caret: None,
            };
            let (target, jump) = make_click(&first, "jump");
            children
                .interact_nested(
                    &target,
                    action(jump),
                    Instant::now(),
                    &mut engine,
                )
                .unwrap();
            let canceled = render(&mut children, &mut engine);
            assert_eq!(canceled.nested[&owner].nested[&wrapper].nested[&iframe].url, preview_url);
            let mut stale = target.clone();
            stale.path.last_mut().unwrap().token = Arc::new(());
            assert!(children
                .interact_nested(&stale, action(jump), Instant::now(), &mut engine)
                .is_none());
            assert!(
                children
                    .interact_nested(&target, action(jump), Instant::now(), &mut engine)
                    .unwrap()
                    .dirty
            );
            let scrolled = render(&mut children, &mut engine);
            let preview = &scrolled.nested[&owner].nested[&wrapper].nested[&iframe];
            assert_eq!(preview.url, format!("{preview_url}#section"));
            assert!(preview.viewport_offset()[1] > 100.0);
            assert_eq!(fetched.get(), 0);
            let (target, show) = make_click(&scrolled, "show");
            assert!(
                children
                    .interact_nested(
                        &target,
                        action(show),
                        Instant::now(),
                        &mut engine
                    )
                    .unwrap()
                    .dirty
            );
            let activated = render(&mut children, &mut engine);
            let preview = &activated.nested[&owner].nested[&wrapper].nested[&iframe];
            let declared = preview.document.get_element_by_id("declared").unwrap();
            assert_eq!(preview.url, format!("{preview_url}#declared"));
            assert!(preview.nested[&declared]
                .document
                .get_element_by_id("loaded")
                .is_some());
            assert_eq!(fetched.get(), 1);
            children
                .slots
                .get_mut(&frame)
                .unwrap()
                .document
                .with_engine(Some(&mut engine), |engine| {
                    engine
                        .host
                        .doc
                        .borrow_mut()
                        .set_attribute(owner, attr, "/replacement");
                })
                .unwrap();
            assert!(children
                .interact_nested(&target, action(show), Instant::now(), &mut engine)
                .is_none());
        }
    }

    #[test]
    fn retained_nested_route_edits_leaf_and_rejects_a_changed_owner() {
        // nested frames run on the page thread, which has this much stack
        std::thread::Builder::new().stack_size(64 * 1024 * 1024)
            .spawn(nested_route_edits).unwrap().join().unwrap();
    }

    fn nested_route_edits() {
        let mut root = donnatella_html::parse("<iframe id=frame></iframe>");
        root.set_url(Some("https://example.test/".into()));
        let frame = root.get_element_by_id("frame").unwrap();
        let host = InlineTarget::from_document(&root, frame).unwrap();
        let mut engine = JsEngine::new(root).unwrap();
        let fetch = |url: &str| {
            let html = match url {
                "https://example.test/outer" => {
                    "<style>body{margin:12px}object{width:170.5px;height:100px}</style><object id=owner data=/middle></object>"
                }
                "https://example.test/middle" => {
                    "<style>body{margin:9px}embed{width:115.5px;height:60.5px}</style><embed id=owner src=/leaf>"
                }
                "https://example.test/leaf" => {
                    r#"
                    <style>body{margin:6px}input{display:block}#slider{width:80px;direction:rtl}
                    select{position:absolute;top:36px;right:0;width:55px;height:22px}</style>
                    <input id=entry size=5 list=entries><input id=slider type=range min=0 max=10 value=5>
                    <datalist id=entries><option id=green value=green><option value=grape>
                    <option value=ghost disabled><option value=blue></datalist>
                    <select id=picker onchange="document.body.setAttribute('data-choice',this.value)">
                    <option value=first>First</option><option id=disabled disabled>Disabled</option>
                    <option id=chosen value=chosen>Chosen</option></select>
                    <input id=swatch type=color value=#112233 style="position:absolute;top:80px"
                        onchange="document.body.setAttribute('data-color',this.value)">
                    <input id=upload type=file accept=.txt style="position:absolute;top:110px"
                        onchange="document.body.setAttribute('data-file',this.files[0].name+'|'+this.files[0].size)">
                    <input id=when type=date value=2025-02-10 style="position:absolute;top:140px"
                        onchange="document.body.setAttribute('data-temporal',this.value)">
                    <script>
                    document.getElementById('entry').addEventListener('keydown', event => {
                        if (event.key === 'ArrowUp') event.preventDefault();
                    });
                    const slider = document.getElementById('slider');
                    let events = '';
                    for (const type of ['input', 'change']) {
                        slider.addEventListener(type, () => {
                            events += type[0] + slider.value;
                            document.body.setAttribute('data-events', events);
                        });
                    }
                    </script>
                "#
                }
                _ => panic!("unexpected fixture request: {url}"),
            };
            Some(embedded::EmbeddedResponse {
                policy: Default::default(),
                status: 200,
                url: url.into(),
                content_type: "text/html".into(),
                body: html.as_bytes().into(),
                refresh_header: None,
                default_style: None, referrer_policy: None, image_preloads: Default::default(),
            })
        };
        let mut children = ChildDocuments::default();
        let snapshot = children
            .render_with_agent(
                frame,
                0,
                None,
                Source::Url("https://example.test/outer"),
                "https://example.test/",
                None,
                ScriptSettings::for_frame(true, None),
                [240, 125],
                (None, None),
                &fetch,
                &|_| None,
                Some(&mut engine),
            )
            .unwrap();
        let object = snapshot.document.get_element_by_id("owner").unwrap();
        let middle = &snapshot.nested[&object];
        let embed = middle.document.get_element_by_id("owner").unwrap();
        let leaf = &middle.nested[&embed];
        let entry = leaf.document.get_element_by_id("entry").unwrap();
        let green = leaf.document.get_element_by_id("green").unwrap();
        let select = leaf.document.get_element_by_id("picker").unwrap();
        let swatch = leaf.document.get_element_by_id("swatch").unwrap();
        let upload = leaf.document.get_element_by_id("upload").unwrap();
        let when = leaf.document.get_element_by_id("when").unwrap();
        let disabled = leaf.document.get_element_by_id("disabled").unwrap();
        let chosen = leaf.document.get_element_by_id("chosen").unwrap();
        let slider = leaf.document.get_element_by_id("slider").unwrap();
        let slider_box = crate::control_box(&leaf.tree.root, slider).unwrap();
        let track = slider_box.range_track().unwrap();
        let range_start = slider_box.control_appearance.range_start.unwrap();
        assert_eq!(range_start, donnatella_css::logical::PhysicalSide::Right);
        let input = crate::control_box(&leaf.tree.root, entry).unwrap();
        let child_point = |parent: &embedded::EmbeddedDocument,
                           node,
                           child: &embedded::EmbeddedDocument,
                           point: [f64; 2]| {
            let [x, y, w, h] = embedded::nested_iframe_bounds(&parent.tree.root, node).unwrap();
            let offset = child.viewport_offset();
            [
                x + (point[0] - offset[0]) * w / f64::from(child.image.width),
                y + (point[1] - offset[1]) * h / f64::from(child.image.height),
            ]
        };
        let point = [input.x + input.width / 2.0, input.y + input.height / 2.0];
        let point = child_point(middle, embed, leaf, point);
        let point = child_point(&snapshot, object, middle, point);
        let hit = embedded::live_nested_hit(
            &snapshot.document,
            &snapshot.tree,
            &snapshot.nested,
            object,
            point,
        )
        .unwrap();
        assert_eq!((hit.path.len(), hit.node), (2, entry));
        let target = NestedTarget {
            outer: Target {
                source: Focus::Inline(frame),
                host,
                token: snapshot.document_token.clone(),
            },
            outer_resource: None,
            path: hit.path,
        };
        let click = Action::Click {
            input: donnatella_js::PointerClick::default(),
            hit: entry,
            focus: Some(entry),
            coordinates: (0, 0),
            range: None,
            nested_fragment: None,
            caret: Some((entry, 0)),
        };
        let result = children
            .interact_nested(&target, click, Instant::now(), &mut engine)
            .unwrap();
        assert_eq!(result.focus, Some(Some(entry)));
        let key = |key| Action::Key {
            node: entry,
            key,
            shift: false,
            control: false,
            range_start: donnatella_css::logical::PhysicalSide::Left,
            textarea: None,
        };
        let edited = children
            .interact_nested(&target, key(gtk4::gdk::Key::g), Instant::now(), &mut engine)
            .unwrap();
        assert!(edited.dirty);
        assert!(
            matches!(edited.picker, Some(NestedPicker::Datalist { node, suggestions, initial: None, require_focus: true })
            if node == entry && suggestions.iter().map(|item| item.value.as_str()).eq(["green", "grape"]))
        );
        let canceled = children
            .interact_nested(
                &target,
                key(gtk4::gdk::Key::Up),
                Instant::now(),
                &mut engine,
            )
            .unwrap();
        assert!(canceled.picker.is_none());
        let opened = children
            .interact_nested(
                &target,
                key(gtk4::gdk::Key::Down),
                Instant::now(),
                &mut engine,
            )
            .unwrap();
        let Some(NestedPicker::Datalist {
            suggestions,
            initial: Some(0),
            ..
        }) = opened.picker
        else {
            panic!("datalist did not open");
        };
        let change_option = children
            .slots
            .get_mut(&frame)
            .unwrap()
            .embedded_objects
            .slots
            .get_mut(&object)
            .unwrap()
            .embedded_objects
            .slots
            .get_mut(&embed)
            .unwrap()
            .document
            .with_engine(Some(&mut engine), |engine| {
                engine
                    .host
                    .doc
                    .borrow_mut()
                    .set_attribute(green, "value", "grass");
            });
        assert!(change_option.is_some());
        let choose_suggestion = |choice| Action::ChooseDatalist {
            node: entry,
            choice,
            require_focus: true,
        };
        assert!(
            !children
                .interact_nested(
                    &target,
                    choose_suggestion(suggestions[0].clone()),
                    Instant::now(),
                    &mut engine
                )
                .unwrap()
                .dirty
        );
        assert!(
            children
                .interact_nested(
                    &target,
                    choose_suggestion(suggestions[1].clone()),
                    Instant::now(),
                    &mut engine
                )
                .unwrap()
                .dirty
        );

        // Drag well beyond the containing frame without re-hit-testing.
        let past_end = [track.end[0] - 300.0, track.end[1]];
        let point = child_point(middle, embed, leaf, past_end);
        let point = child_point(&snapshot, object, middle, point);
        let bounds = [40.0, 30.0, 300.0, 180.0];
        let chooser = crate::control_box(&leaf.tree.root, select).unwrap();
        let anchor = [chooser.x + chooser.width / 2.0, chooser.y + chooser.height];
        let anchor = child_point(middle, embed, leaf, anchor);
        let anchor = child_point(&snapshot, object, middle, anchor);
        let anchor = [
            bounds[0] + anchor[0] * bounds[2] / f64::from(snapshot.image.width),
            bounds[1] + anchor[1] * bounds[3] / f64::from(snapshot.image.height),
        ];
        let point = [
            bounds[0] + point[0] * bounds[2] / f64::from(snapshot.image.width),
            bounds[1] + point[1] * bounds[3] / f64::from(snapshot.image.height),
        ];
        let mut displayed = snapshot.into_frame(FrameSlot {
            node: frame,
            name: None,
            src: None,
            bounds,
        });
        let (leaf_document, revision) = {
            let (leaf, _) = displayed.live_leaf_at(&target.path, None).unwrap();
            (leaf.document.clone(), leaf.runtime.as_ref().unwrap().revision)
        };
        assert!(displayed.install_live_leaf_snapshot(&target.path, revision + 1, leaf_document.clone(), None));
        assert!(!displayed.install_live_leaf_snapshot(&target.path, revision, leaf_document.clone(), None),
            "an older feedback snapshot must not overwrite newer leaf state");
        let queued_stamp = engine.host.validation_stamp();
        let direct_snapshot = displayed.document.clone();
        let direct_revision = displayed.revision;
        engine.eval("document.body.setAttribute('data-timer-update', 'new')").unwrap();
        assert!(!displayed.install_validation_snapshot(direct_revision, direct_snapshot, &queued_stamp),
            "a timer mutation rejects an equal-revision direct-child validation snapshot");
        assert!(!displayed.install_live_leaf_snapshot(
            &target.path, revision + 1, leaf_document.clone(), Some(&queued_stamp)),
            "a timer mutation rejects an equal-revision validation snapshot");
        let mut stale_path = target.path.clone();
        stale_path.last_mut().unwrap().token = Arc::new(());
        let mut stale_wheel_target = target.clone();
        stale_wheel_target.path = stale_path.clone();
        let wheel = || Action::CssWheel {
            hit: entry, wheel: WheelInput { delta: [0.0, 48.0], discrete: true }, viewport: Some(true),
        };
        assert!(children.interact_nested(&stale_wheel_target, wheel(), Instant::now(), &mut engine).is_none(),
            "a replaced leaf token must reject queued wheel input");
        assert!(!displayed.install_live_leaf_snapshot(&stale_path, revision + 2, leaf_document, None),
            "a replaced leaf token must reject feedback");
        let projected_anchor = displayed.live_control_anchor(&target.path, select).unwrap();
        assert!((projected_anchor[0] - anchor[0]).abs() < 0.01);
        assert!((projected_anchor[1] - anchor[1]).abs() < 0.01);
        let (_, projected) = displayed.live_leaf_at(&target.path, Some(point)).unwrap();
        let projected = projected.unwrap();
        assert!((projected[0] - past_end[0]).abs() < 0.01);
        let (position, thumb_radius) = track.position(projected).unwrap();
        assert!(position > 1.0);
        let press = Action::Click {
            input: donnatella_js::PointerClick::default(),
            hit: slider,
            focus: Some(slider),
            coordinates: (0, 0),
            range: Some(RangePress {
                id: 7,
                position: 0.5,
                thumb_radius,
            }),
            nested_fragment: None,
            caret: None,
        };
        for action in [
            press,
            Action::RangeMove {
                id: 7,
                position: Some(position),
                released: false,
            },
            Action::RangeMove {
                id: 7,
                position: None,
                released: true,
            },
            Action::Key {
                node: slider,
                key: gtk4::gdk::Key::Right,
                shift: false,
                control: false,
                range_start,
                textarea: None,
            },
            Action::Key {
                node: slider,
                key: gtk4::gdk::Key::Left,
                shift: false,
                control: false,
                range_start,
                textarea: None,
            },
        ] {
            children
                .interact_nested(&target, action, Instant::now(), &mut engine)
                .unwrap();
        }
        let click_control = |node| Action::Click {
            input: donnatella_js::PointerClick::default(),
            hit: node,
            focus: Some(node),
            coordinates: (0, 0),
            range: None,
            nested_fragment: None,
            caret: None,
        };
        let picker = children
            .interact_nested(&target, click_control(select), Instant::now(), &mut engine)
            .unwrap()
            .picker
            .unwrap();
        assert!(
            matches!(picker, NestedPicker::Select { node, ref choices, .. }
            if node == select && choices.iter().any(|choice| choice.node == disabled && choice.disabled))
        );
        let choose = |option| Action::Select {
            node: select,
            option,
            active: true,
        };
        assert!(
            !children
                .interact_nested(&target, choose(disabled), Instant::now(), &mut engine)
                .unwrap()
                .dirty
        );
        assert!(
            children
                .interact_nested(&target, choose(chosen), Instant::now(), &mut engine)
                .unwrap()
                .dirty
        );
        let picker = children
            .interact_nested(&target, click_control(swatch), Instant::now(), &mut engine)
            .unwrap()
            .picker;
        assert!(
            matches!(picker, Some(NestedPicker::Color { node, alpha: false, .. }) if node == swatch)
        );
        let set_color = || Action::Color {
            node: swatch,
            color: donnatella_css::Color {
                r: 0x12,
                g: 0x34,
                b: 0x56,
                a: 1.0,
            },
        };
        assert!(
            children
                .interact_nested(&target, set_color(), Instant::now(), &mut engine)
                .unwrap()
                .dirty
        );
        let picker = children
            .interact_nested(&target, click_control(upload), Instant::now(), &mut engine)
            .unwrap()
            .picker;
        assert!(
            matches!(picker, Some(NestedPicker::Files { node, ref accept, multiple: false })
            if node == upload && accept.as_deref() == Some(".txt"))
        );
        let files = Arc::from([crate::forms::UploadedFile {
            name: "leaf.txt".into(),
            content_type: "text/plain".into(),
            bytes: Arc::from(b"leaf".as_slice()),
            last_modified: 0,
        }]);
        let set_files = || Action::Files {
            node: upload,
            files: Arc::clone(&files),
        };
        assert!(
            children
                .interact_nested(&target, set_files(), Instant::now(), &mut engine)
                .unwrap()
                .dirty
        );
        use donnatella_dom::TemporalInputKind::{Date, Time};
        let picker = children
            .interact_nested(&target, click_control(when), Instant::now(), &mut engine)
            .unwrap()
            .picker;
        assert!(
            matches!(picker, Some(NestedPicker::Temporal { node, kind: Date, ref value })
            if node == when && value == "2025-02-10")
        );
        let set_temporal = |kind, value: &str| Action::Temporal {
            node: when,
            kind,
            value: value.into(),
        };
        assert!(
            !children
                .interact_nested(
                    &target,
                    set_temporal(Date, "invalid"),
                    Instant::now(),
                    &mut engine
                )
                .unwrap()
                .dirty
        );
        assert!(
            children
                .interact_nested(
                    &target,
                    set_temporal(Date, "2025-03-12"),
                    Instant::now(),
                    &mut engine
                )
                .unwrap()
                .dirty
        );
        let set_attribute = |children: &mut ChildDocuments, engine: &mut JsEngine, name, value| {
            children
                .slots
                .get_mut(&frame)
                .unwrap()
                .embedded_objects
                .slots
                .get_mut(&object)
                .unwrap()
                .embedded_objects
                .slots
                .get_mut(&embed)
                .unwrap()
                .document
                .with_engine(Some(engine), |engine| {
                    let mut doc = engine.host.doc.borrow_mut();
                    match value {
                        Some(value) => {
                            doc.set_attribute(when, name, value);
                        }
                        None => {
                            doc.remove_attribute(when, name);
                        }
                    }
                })
                .unwrap();
        };
        set_attribute(&mut children, &mut engine, "disabled", Some(""));
        assert!(
            !children
                .interact_nested(
                    &target,
                    set_temporal(Date, "2025-03-13"),
                    Instant::now(),
                    &mut engine
                )
                .unwrap()
                .dirty
        );
        set_attribute(&mut children, &mut engine, "disabled", None);
        set_attribute(&mut children, &mut engine, "type", Some("time"));
        assert!(
            !children
                .interact_nested(
                    &target,
                    set_temporal(Date, "09:16"),
                    Instant::now(),
                    &mut engine
                )
                .unwrap()
                .dirty
        );
        assert!(
            children
                .interact_nested(
                    &target,
                    set_temporal(Time, "09:17"),
                    Instant::now(),
                    &mut engine
                )
                .unwrap()
                .dirty
        );
        let outer = children.slots.get_mut(&frame).unwrap();
        let middle = outer.embedded_objects.slots.get_mut(&object).unwrap();
        let leaf = middle.embedded_objects.slots.get_mut(&embed).unwrap();
        let choice = leaf
            .document
            .with_engine(Some(&mut engine), |engine| {
                let doc = engine.host.doc.borrow();
                doc.content_attribute(doc.get_elements_by_tag_name("body")[0], "data-choice")
                    .map(str::to_owned)
            })
            .flatten();
        assert_eq!(choice.as_deref(), Some("chosen"));
        leaf.document
            .with_engine(Some(&mut engine), |engine| {
                let doc = engine.host.doc.borrow();
                let body = doc.get_elements_by_tag_name("body")[0];
                assert_eq!(doc.content_attribute(body, "data-color"), Some("#123456"));
                assert_eq!(doc.content_attribute(body, "data-file"), Some("leaf.txt|4"));
                assert_eq!(doc.content_attribute(body, "data-temporal"), Some("09:17"));
                assert_eq!(&*doc.selected_files(upload)[0].bytes, b"leaf");
            })
            .unwrap();
        assert_eq!(
            leaf.document
                .with_engine(Some(&mut engine), |engine| {
                    engine.host.doc.borrow().text_control_value(entry)
                })
                .flatten()
                .as_deref(),
            Some("grape")
        );
        let events = leaf
            .document
            .with_engine(Some(&mut engine), |engine| {
                let doc = engine.host.doc.borrow();
                doc.content_attribute(doc.get_elements_by_tag_name("body")[0], "data-events")
                    .map(str::to_owned)
            })
            .flatten();
        assert_eq!(events.as_deref(), Some("i10c10i9c9i10c10"));
        middle.document.with_engine(Some(&mut engine), |engine| {
            engine
                .host
                .doc
                .borrow_mut()
                .set_attribute(embed, "src", "/leaf");
        });
        assert!(children.interact_nested(&target, wheel(), Instant::now(), &mut engine).is_none(),
            "a pending navigation must reject queued wheel input");
        assert!(children
            .interact_nested(&target, key(gtk4::gdk::Key::g), Instant::now(), &mut engine)
            .is_none());
        assert!(children
            .interact_nested(
                &target,
                key(gtk4::gdk::Key::Down),
                Instant::now(),
                &mut engine
            )
            .is_none());
        assert!(children
            .interact_nested(
                &target,
                choose_suggestion(suggestions[1].clone()),
                Instant::now(),
                &mut engine
            )
            .is_none());
        assert!(children
            .interact_nested(&target, choose(chosen), Instant::now(), &mut engine)
            .is_none());
        assert!(children
            .interact_nested(&target, set_color(), Instant::now(), &mut engine)
            .is_none());
        assert!(children
            .interact_nested(&target, set_files(), Instant::now(), &mut engine)
            .is_none());
        assert!(children
            .interact_nested(
                &target,
                set_temporal(Time, "09:18"),
                Instant::now(),
                &mut engine
            )
            .is_none());
        assert!(children
            .interact_nested(
                &target,
                Action::RangeMove {
                    id: 7,
                    position: None,
                    released: true
                },
                Instant::now(),
                &mut engine
            )
            .is_none());
    }
}
