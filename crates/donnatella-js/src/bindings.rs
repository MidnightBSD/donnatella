//! JS bindings: builds the `document`, element, `console`, `location` and
//! timer objects on top of a [`DomHost`].

pub(crate) mod metadata;
mod marquee;
mod output;
pub(crate) use output::dispatch_reset_event;
mod hyperlink;
pub(crate) mod command;
pub(crate) mod popover;
pub(crate) mod command_event;
pub(crate) mod error_event;
pub(crate) mod submit_event;
mod token_list;
pub(crate) mod table;
pub(crate) mod text_tracks;
pub(crate) mod media_playback;
mod geometry;
mod validation;
pub(crate) mod file_list;
mod indexed_list;
mod stylesheet;
mod media_list;
pub(crate) mod data_transfer;
mod textarea;
mod script_element;
pub(crate) mod sanitizer;
mod input_numeric;
mod picker;
mod selection;
pub(crate) mod text_selection;
mod shadow;
mod parser;
pub(crate) mod child_document;
pub(crate) mod window_named;
mod ui_events;
pub(crate) use ui_events::{RelatedEvent, fire_click, fire_focus_event, fire_mouse_event};
pub use ui_events::{MousePosition, PointerClick};

type ElementGetter = fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult2<JsValue>;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use boa_engine::gc::{Finalize, Trace};
use boa_engine::job::PromiseJob;
use boa_engine::native_function::NativeFunction;
use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::{Attribute, PropertyDescriptor, PropertyKey};
use boa_engine::{js_string, Context, JsArgs, JsData, JsError, JsNativeError, JsString, JsValue};
use donnatella_dom::{Document, Namespace, NodeId, NodeKind, DOCUMENT_NODE};

use crate::host::DomHost;

pub(crate) type JsResult2<T> = Result<T, JsError>;

// ---- capture types -----------------------------------------------------------

#[derive(Clone, Trace, Finalize)]
pub struct Cap {
    #[unsafe_ignore_trace]
    pub host: Rc<DomHost>,
    /// Zero is the active document; one is its shared inert template-owner
    /// document backed by the same node arena.
    pub template_depth: u32,
    pub document_node: NodeId,
}

#[derive(Clone, Trace, Finalize, JsData)]
pub struct ElCap {
    #[unsafe_ignore_trace]
    pub host: Rc<DomHost>,
    pub node: NodeId,
    /// Shared identity; host/node are the location snapshot used by this stage.
    #[unsafe_ignore_trace]
    pub(crate) identity: Rc<NodeIdentity>,
}

/// Stable JS node identity, separate from its current document and arena ID.
/// Arena transfers reindex the same identity in the destination host.
pub(crate) struct NodeIdentity {
    location: RefCell<NodeLocation>,
    pub(crate) constructing_entry_list: Cell<bool>,
    click_in_progress: Cell<bool>,
    pub(crate) toggle_source: RefCell<Option<ElementCapture>>,
    pub(crate) command_target: RefCell<Option<(u64, std::rc::Weak<NodeIdentity>)>>,
    pub(crate) popover_target: RefCell<Option<(u64, std::rc::Weak<NodeIdentity>)>>,
}

#[derive(Clone)]
pub(crate) struct NodeLocation {
    pub(crate) host: Rc<DomHost>,
    pub(crate) node: NodeId,
}

impl NodeIdentity {
    pub(crate) fn new(host: Rc<DomHost>, node: NodeId) -> Self {
        Self { location: RefCell::new(NodeLocation { host, node }), constructing_entry_list: Default::default(), click_in_progress: Cell::new(false), toggle_source: RefCell::new(None), command_target: RefCell::new(None), popover_target: RefCell::new(None) }
    }
    pub(crate) fn relocate(&self, host: Rc<DomHost>, node: NodeId) {
        *self.location.borrow_mut() = NodeLocation { host, node };
    }
    pub(crate) fn location(&self) -> NodeLocation {
        self.location.borrow().clone()
    }
}

impl ElCap {
    pub(crate) fn new(host: Rc<DomHost>, node: NodeId) -> Self {
        let identity = host.node_identity(node);
        Self { host, node, identity }
    }
    pub(crate) fn from_data(data: &ElementData) -> Self {
        let location = data.identity.location();
        Self { host: location.host, node: location.node, identity: data.identity.clone() }
    }
    pub(crate) fn current(&self) -> Self {
        let location = self.identity.location();
        Self { host: location.host, node: location.node, identity: self.identity.clone() }
    }

    pub(crate) fn capture(&self) -> ElementCapture {
        ElementCapture { identity: self.identity.clone() }
    }
}

/// A retained capability that does not hold an obsolete host/arena snapshot.
#[derive(Clone, Trace, Finalize)]
pub(crate) struct ElementCapture {
    #[unsafe_ignore_trace]
    identity: Rc<NodeIdentity>,
}

impl ElementCapture {
    pub(crate) fn resolved(&self) -> ElCap {
        let location = self.identity.location();
        ElCap { host: location.host, node: location.node, identity: self.identity.clone() }
    }
}

pub(crate) fn element_native(method: ElementGetter, cap: &ElCap) -> NativeFunction {
    NativeFunction::from_copy_closure_with_captures(
        move |this, args, cap: &ElementCapture, ctx| {
            let cap = cap.resolved();
            let result = method(this, args, &cap, ctx);
            finish_dom_operation(&cap.current().host, ctx);
            result
        },
        cap.capture(),
    )
}

/// Like [`element_native`], but for methods every node has: they act on the
/// node they are called on, so `a.matches.call(b, s)` asks about `b`.
fn node_native(method: ElementGetter, cap: &ElCap) -> NativeFunction {
    NativeFunction::from_copy_closure_with_captures(
        move |this, args, cap: &ElementCapture, ctx| {
            let cap = element_cap(this, ctx).unwrap_or_else(|| cap.resolved());
            let result = method(this, args, &cap, ctx);
            finish_dom_operation(&cap.current().host, ctx);
            result
        },
        cap.capture(),
    )
}

/// Every element wrapper has the same methods and accessors. Each realm makes
/// one function for each and shares it, so a wrapper costs a few property
/// slots rather than dozens of function objects of its own.
#[derive(Default, Trace, Finalize, JsData)]
struct SharedNatives(std::collections::HashMap<usize, JsValue>);

/// The shared form of [`element_native`]: it acts on the element it is called on.
fn shared_native(method: ElementGetter, ctx: &mut Context) -> JsValue {
    let key = method as usize;
    let realm = ctx.realm().clone();
    if let Some(found) = realm.host_defined().get::<SharedNatives>().and_then(|shared| shared.0.get(&key)) {
        return found.clone();
    }
    let function = nf(
        NativeFunction::from_copy_closure(move |this, args, ctx| {
            let Some(cap) = element_cap(this, ctx) else {
                return Err(JsNativeError::typ().with_message("Illegal invocation").into());
            };
            let result = method(this, args, &cap, ctx);
            finish_dom_operation(&cap.current().host, ctx);
            result
        }),
        ctx,
    );
    let mut host_defined = realm.host_defined_mut();
    if !host_defined.has::<SharedNatives>() {
        host_defined.insert(SharedNatives::default());
    }
    if let Some(shared) = host_defined.get_mut::<SharedNatives>() {
        shared.0.insert(key, function.clone());
    }
    function
}

/// Like [`shared_native`], for a prototype: a receiver that is not a node
/// (the document, which has members of its own) gets `undefined` where the
/// standard asks for a `TypeError`.
fn prototype_native(method: ElementGetter, ctx: &mut Context) -> JsValue {
    nf(
        NativeFunction::from_copy_closure(move |this, args, ctx| {
            let Some(cap) = element_cap(this, ctx) else {
                return Ok(JsValue::undefined());
            };
            let result = method(this, args, &cap, ctx);
            finish_dom_operation(&cap.current().host, ctx);
            result
        }),
        ctx,
    )
}

/// Put the members every node has on `Node.prototype`, and those every
/// element has on `Element.prototype` and `HTMLElement.prototype`.
///
/// Each wrapper also carries them as own properties, which are the ones
/// found by a plain `node.firstChild`. The prototypes are for scripts that
/// take a member from there: `Object.getOwnPropertyDescriptor(
/// Node.prototype, "firstChild").get`, `Element.prototype.matches.call(…)`.
///
/// This runs after the scripts that set up the document: they give the
/// document a member only when it has none by that name, and the document
/// inherits from `Node.prototype`.
pub(crate) fn install_prototype_members(ctx: &mut Context) -> JsResult2<()> {
    let Some((node, element, html_element)) = ctx.realm().host_defined().get::<metadata::DomPrototypes>()
        .map(|protos| (protos.node.clone(), protos.element.clone(), protos.html_element.clone()))
    else {
        return Ok(());
    };
    let (node, element, html_element) = (&node, &element, &html_element);
    type Accessor = (&'static str, ElementGetter, Option<ElementGetter>);
    type Method = (&'static str, ElementGetter);
    let node_accessors: &[Accessor] = &[
        ("parentNode", el_get_parent, None),
        ("parentElement", el_get_parent_element, None),
        ("childNodes", el_get_child_nodes, None),
        ("firstChild", el_get_first_child, None),
        ("lastChild", el_get_last_child, None),
        ("nextSibling", el_get_next_sibling, None),
        ("previousSibling", el_get_prev_sibling, None),
        ("nodeType", el_get_node_type, None),
        ("nodeName", el_get_node_name, None),
        ("nodeValue", el_get_node_value, Some(el_set_node_value)),
        ("textContent", el_get_text_content, Some(el_set_text_content)),
        ("ownerDocument", el_get_owner_document, None),
        ("baseURI", el_get_base_uri, None),
    ];
    let node_methods: &[Method] = &[
        ("appendChild", el_append_child),
        ("removeChild", el_remove_child),
        ("insertBefore", el_insert_before),
        ("cloneNode", el_clone_node),
        ("contains", el_contains),
        ("addEventListener", el_add_event_listener),
        ("removeEventListener", el_remove_event_listener),
        ("dispatchEvent", el_dispatch_event),
    ];
    let element_accessors: &[Accessor] = &[
        ("id", el_get_id, Some(el_set_id)),
        ("className", el_get_class_name, Some(el_set_class_name)),
        ("classList", el_get_class_list, Some(el_set_class_list)),
        ("tagName", el_get_tag_name, None),
        ("localName", el_get_local_name, None),
        ("namespaceURI", el_get_namespace_uri, None),
        ("prefix", el_get_prefix, None),
        ("innerHTML", el_get_inner_html, Some(el_set_inner_html)),
        ("outerHTML", el_get_outer_html, None),
        ("children", el_get_children, None),
        ("childElementCount", el_get_child_element_count, None),
        ("firstElementChild", el_get_first_element_child, None),
        ("lastElementChild", el_get_last_element_child, None),
        ("nextElementSibling", el_get_next_element_sibling, None),
        ("previousElementSibling", el_get_prev_element_sibling, None),
        ("scrollLeft", geometry::scroll_left, Some(geometry::set_scroll_left)),
        ("scrollTop", geometry::scroll_top, Some(geometry::set_scroll_top)),
    ];
    let element_methods: &[Method] = &[
        ("getAttribute", el_get_attribute),
        ("setAttribute", el_set_attribute),
        ("setAttributeNS", el_set_attribute_ns),
        ("getAttributeNS", el_get_attribute_ns),
        ("hasAttribute", el_has_attribute),
        ("removeAttribute", el_remove_attribute),
        ("querySelectorAll", el_query_selector_all),
        ("querySelector", el_query_selector),
        ("matches", el_matches),
        ("closest", el_closest),
        ("getElementsByTagName", el_get_elements_by_tag_name),
        ("getElementsByClassName", el_get_elements_by_class_name),
        ("getElementsByTagNameNS", el_get_elements_by_tag_name_ns),
        ("getBoundingClientRect", geometry::bounding_client_rect),
        ("getClientRects", geometry::client_rects),
        ("scroll", geometry::element_scroll_to),
        ("scrollTo", geometry::element_scroll_to),
        ("scrollBy", geometry::element_scroll_by),
        ("scrollIntoView", geometry::scroll_into_view),
    ];
    let html_accessors: &[Accessor] = &[
        ("style", el_get_style, Some(el_set_style)),
        ("title", el_get_title, Some(el_set_title)),
        ("nonce", el_get_nonce, Some(el_set_nonce)),
    ];
    let html_methods: &[Method] = &[("focus", el_focus), ("blur", el_blur), ("click", el_click)];
    for (prototype, accessors, methods) in [
        (node, node_accessors, node_methods),
        (element, element_accessors, element_methods),
        (html_element, html_accessors, html_methods),
    ] {
        for &(name, get, set) in accessors {
            if prototype.has_own_property(js_string!(name), ctx)? {
                continue;
            }
            let mut descriptor = PropertyDescriptor::builder()
                .get(prototype_native(get, ctx))
                .enumerable(true)
                .configurable(true);
            if let Some(set) = set {
                descriptor = descriptor.set(prototype_native(set, ctx));
            }
            prototype.define_property_or_throw(js_string!(name), descriptor.build(), ctx)?;
        }
        for &(name, method) in methods {
            if prototype.has_own_property(js_string!(name), ctx)? {
                continue;
            }
            let descriptor = PropertyDescriptor::builder()
                .value(prototype_native(method, ctx))
                .writable(true)
                .enumerable(true)
                .configurable(true);
            prototype.define_property_or_throw(js_string!(name), descriptor.build(), ctx)?;
        }
    }
    Ok(())
}

/// The end of a method a script called: queue the follow-up work and run
/// custom element reactions. Reactions are page script, so they must never run
/// while an operation still holds nodes it has checked but not yet used.
pub(crate) fn finish_dom_operation(host: &Rc<DomHost>, ctx: &mut Context) {
    schedule_dom_updates(host, ctx);
    if !host.retired.get() {
        crate::mutation::react(host, ctx);
    }
}

/// Queue the work that follows a change. Runs no page script.
pub(crate) fn schedule_dom_updates(host: &Rc<DomHost>, ctx: &mut Context) {
    if host.retired.get() {
        return;
    }
    crate::document_realm::prune_initial_frames(host);
    shadow::schedule_slot_changes(host, ctx);
    crate::mutation::schedule(host, ctx);
    schedule_selectedcontent_update(host, ctx);
    text_tracks::list_events::collect(host, None, ctx);
}

fn schedule_selectedcontent_update(host: &Rc<DomHost>, ctx: &mut Context) {
    if host.selectedcontent_job_pending.get()
        || !host.doc.try_borrow().is_ok_and(|doc| doc.has_queued_selectedcontent_updates())
    {
        return;
    }
    host.selectedcontent_job_pending.set(true);
    let host = host.clone();
    ctx.enqueue_job(PromiseJob::with_realm(move |ctx| {
        host.selectedcontent_job_pending.set(false);
        if !host.retired.get() && host.doc.borrow().has_queued_selectedcontent_updates() {
            host.doc.borrow_mut().flush_selectedcontent_updates();
            host.mark_dirty();
            shadow::schedule_slot_changes(&host, ctx);
        }
        Ok(JsValue::undefined())
    }, ctx.realm().clone()).into());
}

fn install_form_prototype(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let bind = |method: ElementGetter| NativeFunction::from_copy_closure(move |this, args, ctx| {
        let (host, node) = metadata::receiver(this, metadata::Interface::Form, ctx)?;
        let cap = ElCap::new(host, node);
        let result = method(this, args, &cap, ctx);
        finish_dom_operation(&cap.host, ctx);
        result
    });
    for (name, method) in [
        ("reset", output::reset as ElementGetter),
        ("submit", el_form_submit),
        ("requestSubmit", el_form_request_submit),
        ("checkValidity", validation::check_form),
        ("reportValidity", validation::report_form),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), bind(method)).name(js_string!(name)).build();
        prototype.define_property_or_throw(
            js_string!(name), PropertyDescriptor::builder().value(function)
                .writable(true).enumerable(true).configurable(true).build(), ctx,
        )?;
    }
    for (name, get) in [("elements", table::form_elements as ElementGetter), ("length", table::form_length)] {
        let function = FunctionObjectBuilder::new(ctx.realm(), bind(get))
            .name(js_string!(format!("get {name}"))).build();
        define_accessor(prototype, name, function.into(), None, ctx)?;
    }
    Ok(())
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn javascript_base_uri_uses_only_the_first_connected_html_base() {
        let mut doc = donnatella_html::parse("<p><a id=link href=page>page</a>");
        doc.url = Some("https://example.test/index.html".into());
        let mut engine = crate::JsEngine::new(doc).unwrap();
        let result = engine.eval(r#"
            const foreign = document.createElementNS("http://www.w3.org/2000/svg", "base");
            foreign.setAttribute("href", "mailto:foreign@example.test");
            document.head.append(foreign);
            const link = document.getElementById("link");
            const bases = [document.baseURI, link.baseURI, link.href];

            const html = document.createElement("base");
            html.href = "/assets/";
            document.head.append(html);
            bases.push(document.baseURI, link.baseURI, link.href);

            const later = document.createElement("base");
            later.href = "mailto:html@example.test";
            document.head.append(later);
            bases.push(document.baseURI);
            html.remove();
            bases.push(document.baseURI, link.baseURI);
            later.remove();
            bases.push(document.baseURI);
            bases.join("|");
        "#).unwrap();
        assert_eq!(
            result.as_string().unwrap().to_std_string_escaped(),
            concat!(
                "https://example.test/index.html|https://example.test/index.html|https://example.test/page|",
                "https://example.test/assets/|https://example.test/assets/|https://example.test/assets/page|",
                "https://example.test/assets/|mailto:html@example.test|mailto:html@example.test|",
                "https://example.test/index.html",
            )
        );
    }

    #[test]
    fn template_contents_have_their_own_owner_document() {
        let mut engine = crate::JsEngine::new(donnatella_html::parse(
            "<base href='https://active.example/root/'><template id=one><span id=inside></span><template id=nested><b id=deep></b></template></template><template id=two><i id=other></i></template>",
        )).unwrap();
        let result = engine.eval(r#"
          const one = document.getElementById('one');
          const two = document.getElementById('two');
          const inside = one.content.querySelector('#inside');
          const nested = one.content.querySelector('#nested');
          const deep = nested.content.querySelector('#deep');
          const inert = one.content.ownerDocument;
          const made = inert.createElement('u');
          const madeInitiallyOwned = made.ownerDocument === inert;
          const movedContent = two.content.querySelector('#other');
          const sameTemplateOwnerBeforeMove = one.content.ownerDocument === two.content.ownerDocument;
          const other = document.implementation.createHTMLDocument('other');
          const adopted = other.adoptNode(two);
          document.body.append(made);
          const inertRoot = inert.createElement('html');
          const link = inert.createElement('a');
          link.setAttribute('href', 'page');
          inertRoot.append(link);
          inert.append(inertRoot);
          const separateRoot = inert.documentElement === inertRoot && document.documentElement !== inertRoot &&
            inert.querySelector('#one') === null;
          link.remove();
          const ownerAfterRemove = link.ownerDocument === inert;
          inertRoot.append(link);
          inertRoot.replaceChildren();
          [
            inside.ownerDocument === one.content.ownerDocument,
            sameTemplateOwnerBeforeMove,
            nested.ownerDocument === one.content.ownerDocument,
            deep.ownerDocument === nested.content.ownerDocument,
            nested.content.ownerDocument === inert,
            inside.ownerDocument !== document,
            madeInitiallyOwned,
            made.ownerDocument === document,
            adopted.ownerDocument === other,
            adopted.content.ownerDocument !== one.content.ownerDocument,
            movedContent.ownerDocument === adopted.content.ownerDocument,
            inert.defaultView === null,
            inert.baseURI === 'about:blank' && document.baseURI === 'https://active.example/root/',
            separateRoot,
            ownerAfterRemove,
            link.ownerDocument === inert && inertRoot.childNodes.length === 0,
            link.href === 'page'
          ].join('|');
        "#).unwrap();
        assert_eq!(result.as_string().unwrap().to_std_string_escaped(), "true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|true|true");
    }

    #[test]
    fn wrappers_and_captures_share_a_weakly_cached_identity() {
        let mut engine = crate::JsEngine::new(Document::new()).unwrap();
        let node = engine.host.doc.borrow_mut().create_element("div", Namespace::Html);
        let first = ElCap::new(engine.host.clone(), node);
        let second = ElCap::new(engine.host.clone(), node);
        assert!(Rc::ptr_eq(&first.identity, &second.identity));
        let wrapper = element_obj(&engine.host, node, &mut engine.ctx).unwrap();
        let data = wrapper.downcast_ref::<ElementData>().unwrap();
        assert!(Rc::ptr_eq(&first.identity, &data.identity));
        let from_wrapper = ElCap::from_data(&data);
        assert!(Rc::ptr_eq(&first.identity, &from_wrapper.identity));
        assert!(Rc::ptr_eq(&from_wrapper.host, &engine.host));
        assert_eq!(from_wrapper.node, node);

        let detached_node = engine.host.doc.borrow_mut().create_element("span", Namespace::Html);
        let ephemeral = ElCap::new(engine.host.clone(), detached_node);
        let weak = Rc::downgrade(&ephemeral.identity);
        drop(ephemeral);
        assert!(weak.upgrade().is_none(), "identity cache must not keep nodes alive");
    }

    #[test]
    fn element_style_assignment_forwards_to_the_live_declaration() {
        let mut engine = crate::JsEngine::new(donnatella_html::parse("<input id=field>")).unwrap();
        let result = engine.eval(r#"
            const input = document.getElementById('field');
            const style = input.style;
            input.style = 'color: red';
            const changed = input.style === style && style.color === 'red';
            input.style = '';
            const cleared = input.style === style && style.cssText === '' && style.color === '';

            const descriptor = Object.getOwnPropertyDescriptor(input, 'style');
            const replacement = { cssText: '' };
            Object.defineProperty(input, 'style', {
                get: () => replacement,
                set: descriptor.set,
            });
            input.style = 'color: blue';
            changed && cleared && replacement.cssText === 'color: blue' && style.color === '';
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }

    #[test]
    fn retained_receivers_resolve_the_identity_location_at_use_time() {
        // Redirect isolated test identities between pre-existing nodes to
        // exercise retained receivers independently of arena transfer.
        let mut engine = crate::JsEngine::new(donnatella_html::parse("<table><tr id='source'><td id='old'>old</td></tr></table><iframe id='frame' sandbox='allow-forms'></iframe>")).unwrap();
        engine.eval(r#"
            var other = document.implementation.createHTMLDocument('other');
            var table = other.createElement('table'); other.body.appendChild(table);
            var destination = table.insertRow(); destination.id = 'destination';
            var cell = destination.insertCell(); cell.id = 'new'; cell.textContent = 'new';
            destination.style.color = 'blue'; destination.className = 'later';
            var targetFrame = other.createElement('iframe'); targetFrame.setAttribute('sandbox', 'allow-scripts');
            var source = document.getElementById('source'), frame = document.getElementById('frame');
            var getter = source.getAttribute, style = source.style, cells = source.cells;
            var classes = source.classList, tokens = frame.sandbox;
        "#).unwrap();
        let source = engine.eval("source").unwrap().as_object().unwrap();
        let destination = engine.eval("destination").unwrap().as_object().unwrap();
        let frame = engine.eval("frame").unwrap().as_object().unwrap();
        let target_frame = engine.eval("targetFrame").unwrap().as_object().unwrap();
        let source_identity = source.downcast_ref::<ElementData>().unwrap().identity.clone();
        let destination_location = destination.downcast_ref::<ElementData>().unwrap().identity.location();
        let frame_identity = frame.downcast_ref::<ElementData>().unwrap().identity.clone();
        let frame_location = target_frame.downcast_ref::<ElementData>().unwrap().identity.location();
        *source_identity.location.borrow_mut() = destination_location;
        *frame_identity.location.borrow_mut() = frame_location;
        let result = engine.eval(r#"
          getter.call(source, 'id') === 'destination' && source.ownerDocument === other &&
            style.color === 'blue' && style.getPropertyValue('color') === 'blue' &&
            cells.length === 1 && cells[0].id === 'new' && cells.item(0).textContent === 'new' &&
            cells.namedItem('new') === cells[0] && Object.keys(cells).join(',') === '0' &&
            Object.getOwnPropertyDescriptor(cells, 'new').value === cells[0] &&
            classes.contains('later') && tokens.contains('allow-scripts') &&
            !tokens.contains('allow-forms');
        "#).unwrap();
        assert!(result.to_boolean());
        engine.eval("style.color = 'green'; classes.add('resolved'); tokens.add('allow-forms');").unwrap();
        let result = engine.eval("destination.style.color === 'green' && destination.className.includes('resolved') && targetFrame.getAttribute('sandbox').includes('allow-forms')").unwrap();
        assert!(result.to_boolean());
    }
}

/// Rust data attached to every element/text-node JS object.
#[derive(Trace, Finalize, JsData)]
pub struct ElementData {
    #[unsafe_ignore_trace]
    pub(crate) identity: Rc<NodeIdentity>,
}

#[derive(Trace, Finalize, JsData)]
struct DocumentData {
    cap: Cap,
    realm: boa_engine::realm::Realm,
    global: Option<JsObject>,
    sheets: boa_engine::gc::GcRefCell<stylesheet::DocumentSheets>,
}

pub(crate) fn document_realm(host: &DomHost) -> Option<boa_engine::realm::Realm> {
    let document = host.document_obj.borrow();
    let data = document.as_ref()?.downcast_ref::<DocumentData>()?;
    Some(data.realm.clone())
}

pub(crate) fn stored_document_global(host: &DomHost) -> Option<JsObject> {
    if !host.has_browsing_context.get() {
        return None;
    }
    let document = host.document_obj.borrow();
    let data = document.as_ref()?.downcast_ref::<DocumentData>()?;
    data.global.clone()
}

pub(crate) fn document_global(host: &DomHost) -> Option<JsObject> {
    let global = stored_document_global(host)?;
    document_realm(host).and_then(|realm| crate::WindowProxy::in_realm(&realm))
        .is_none_or(|proxy| proxy.is_current_global(&global))
        .then_some(global)
}

pub(crate) fn document_window_proxy(host: &DomHost) -> Option<crate::WindowProxy> {
    document_global(host)?;
    crate::WindowProxy::in_realm(&document_realm(host)?)
}

pub(crate) fn document_window(host: &DomHost) -> Option<JsObject> {
    document_window_proxy(host).map(|proxy| proxy.object()).or_else(|| document_global(host))
}

pub(crate) fn in_document_realm<T>(
    host: &DomHost, ctx: &mut Context, action: impl FnOnce(&mut Context) -> T,
) -> T {
    let previous = document_realm(host).filter(|realm| realm != ctx.realm())
        .map(|realm| ctx.enter_realm(realm));
    let result = action(ctx);
    if let Some(previous) = previous {
        ctx.enter_realm(previous);
    }
    result
}

pub(crate) fn node_location(value: &JsValue, ctx: &mut Context) -> Option<NodeLocation> {
    if let Some(object) = value.as_object() {
        if let Some(data) = object.downcast_ref::<DocumentData>() {
            return Some(NodeLocation { host: data.cap.host.clone(), node: data.cap.document_node });
        }
    }
    element_cap(value, ctx).map(|cap| cap.identity.location())
}

fn move_before(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let parent = node_location(this, ctx)
        .filter(|parent| parent.host.doc.borrow().is_document_node(parent.node) || parent.host.doc.borrow().is_element(parent.node))
        .ok_or_else(|| JsNativeError::typ().with_message("Invalid moveBefore receiver"))?;
    let [node, reference, ..] = args else {
        return Err(JsNativeError::typ().with_message("moveBefore requires two arguments").into());
    };
    let node = node_location(node, ctx)
        .ok_or_else(|| JsNativeError::typ().with_message("moveBefore requires a Node"))?;
    let reference = if reference.is_null_or_undefined() {
        None
    } else {
        Some(node_location(reference, ctx)
            .ok_or_else(|| JsNativeError::typ().with_message("The reference must be a Node or null"))?)
    };
    let result = if !Rc::ptr_eq(&node.host, &parent.host) {
        Err(donnatella_dom::MoveError::HierarchyRequest)
    } else {
        let mut doc = parent.host.doc.borrow_mut();
        if reference.as_ref().is_some_and(|other| !Rc::ptr_eq(&other.host, &parent.host)) {
            if doc.shadow_including_root(parent.node) != doc.shadow_including_root(node.node)
                || doc.is_shadow_including_descendant(parent.node, node.node)
            {
                Err(donnatella_dom::MoveError::HierarchyRequest)
            } else {
                Err(donnatella_dom::MoveError::NotFound)
            }
        } else {
            doc.move_before(parent.node, node.node, reference.map(|reference| reference.node))
        }
    };
    match result {
        Ok(()) => {
            parent.host.mark_dirty();
            finish_dom_operation(&parent.host, ctx);
            Ok(JsValue::undefined())
        }
        Err(donnatella_dom::MoveError::HierarchyRequest) => Err(crate::dom_exception::new_error(
            "HierarchyRequestError", "The node cannot be moved to this parent", ctx,
        )),
        Err(donnatella_dom::MoveError::NotFound) => Err(crate::dom_exception::new_error(
            "NotFoundError", "The reference is not a child of this parent", ctx,
        )),
    }
}

fn append_nodes(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let result = append_all(this, args, ctx);
    // the receiver may have been adopted elsewhere while arguments converted
    if let Some(parent) = node_location(this, ctx) {
        finish_dom_operation(&parent.host, ctx);
    }
    result
}

fn append_all(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let receiver = |ctx: &mut Context| {
        node_location(this, ctx)
        .filter(|parent| parent.host.doc.borrow().is_document_node(parent.node) || parent.host.doc.borrow().is_element(parent.node))
            .ok_or_else(|| JsNativeError::typ().with_message("Invalid ParentNode receiver"))
    };
    receiver(ctx)?;

    enum Part {
        Node(JsValue),
        Text(String),
    }

    let parts = args.iter().map(|value| {
        if node_location(value, ctx).is_some() {
            Ok(Part::Node(value.clone()))
        } else {
            Ok(Part::Text(value.to_string(ctx)?.to_std_string_escaped()))
        }
    }).collect::<JsResult2<Vec<_>>>()?;
    // String conversion can run user code and adopt the receiver or any argument.
    let location = receiver(ctx)?;
    let parent = ElCap::new(location.host, location.node);
    let locate = |part: Part, ctx: &mut Context| match part {
        Part::Node(value) => node_location(&value, ctx).expect("converted Node"),
        Part::Text(text) => NodeLocation {
            host: parent.host.clone(),
            node: parent.host.doc.borrow_mut().create_text(&text),
        },
    };
    let mut parts = parts.into_iter();
    let Some(first) = parts.next() else { return Ok(JsValue::undefined()) };
    if parts.len() == 0 {
        insert_location(locate(first, ctx), &parent, None, ctx)?;
    } else {
        let fragment = parent.host.doc.borrow_mut().create_document_fragment();
        let target = ElCap::new(parent.host.clone(), fragment);
        for part in std::iter::once(first).chain(parts) {
            insert_location(locate(part, ctx), &target, None, ctx)?;
        }
        insert_location(NodeLocation { host: parent.host.clone(), node: fragment }, &parent, None, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn install_parent_node_methods(object: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    for (name, length, method) in [
        ("moveBefore", 2, move_before as boa_engine::native_function::NativeFunctionPointer),
        ("append", 0, append_nodes),
    ] {
        let method = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(method))
            .name(js_string!(name)).length(length).build();
        object.define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder().value(method).writable(true).enumerable(true).configurable(true).build(),
            ctx,
        )?;
    }
    Ok(())
}

fn install_is_connected(object: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|this, _, ctx| {
        let location = node_location(this, ctx)
            .ok_or_else(|| JsNativeError::typ().with_message("Invalid Node receiver"))?;
        let connected = location.host.doc.borrow().is_connected(location.node);
        Ok(connected.into())
    })).name(js_string!("get isConnected")).build();
    object.define_property_or_throw(
        js_string!("isConnected"), PropertyDescriptor::builder().get(get).enumerable(true).configurable(true).build(), ctx,
    ).map(|_| ())
}

/// Turn a native function into a callable JS value.
pub(crate) fn nf(f: NativeFunction, ctx: &mut Context) -> JsValue {
    JsValue::from(FunctionObjectBuilder::new(ctx.realm(), f).build())
}

pub(crate) fn arg_string(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult2<String> {
    match args.get(i) {
        Some(v) => Ok(v.to_string(ctx)?.to_std_string_escaped()),
        None => Ok(String::new()),
    }
}

pub(crate) fn define_accessor(
    object: &JsObject,
    name: &str,
    get: JsValue,
    set: Option<JsValue>,
    ctx: &mut Context,
) -> JsResult2<()> {
    let mut descriptor = PropertyDescriptor::builder()
        .get(get)
        .enumerable(true)
        .configurable(true);
    if let Some(setter) = set {
        descriptor = descriptor.set(setter);
    }
    object
        .define_property_or_throw(js_string!(name), descriptor.build(), ctx)
        .map(|_| ())
}

fn required_string(args: &[JsValue], ctx: &mut Context) -> JsResult2<String> {
    if args.is_empty() {
        return Err(JsNativeError::typ().with_message("Missing argument").into());
    }
    arg_string(args, 0, ctx)
}

fn node_to_js(host: &Rc<DomHost>, node: NodeId, ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(element_obj(host, node, ctx)?))
}

pub(crate) fn node_owner_document_depth(host: &Rc<DomHost>, node: NodeId) -> u32 {
    if let Some(depth) = host.template_node_owner_depths.borrow().get(&node).copied() {
        return depth;
    }
    if host.doc.borrow().is_document_node(node) {
        return 0;
    }
    let (parent, template_host) = {
        let doc = host.doc.borrow();
        (doc.parent(node), doc.template_host(node))
    };
    if let Some(parent) = parent {
        node_owner_document_depth(host, parent)
    } else if template_host.is_some() {
        1
    } else {
        0
    }
}

fn set_node_owner_document_depth(host: &Rc<DomHost>, node: NodeId, depth: u32) {
    let mut owners = host.template_node_owner_depths.borrow_mut();
    if depth == 0 {
        owners.remove(&node);
    } else {
        owners.insert(node, depth);
    }
}

fn clear_subtree_owner_document_depths(host: &Rc<DomHost>, node: NodeId) {
    let (children, template_content) = {
        let doc = host.doc.borrow();
        (doc.children(node).to_vec(), doc.template_content(node))
    };
    host.template_node_owner_depths.borrow_mut().remove(&node);
    if let Some(content) = template_content {
        clear_subtree_owner_document_depths(host, content);
    }
    for child in children {
        clear_subtree_owner_document_depths(host, child);
    }
}

pub(crate) fn element_cap(value: &JsValue, ctx: &mut Context) -> Option<ElCap> {
    let object = value.as_object()?;
    if let Some(data) = object.downcast_ref::<ElementData>() {
        return Some(ElCap::from_data(&data));
    }
    let target = table::indexed_proxy_target(&object, ctx)?;
    let data = target.downcast_ref::<ElementData>()?;
    Some(ElCap::from_data(&data))
}

pub(crate) fn js_to_node_in(v: &JsValue, host: &Rc<DomHost>, ctx: &mut Context) -> Option<NodeId> {
    let cap = element_cap(v, ctx)?;
    Rc::ptr_eq(&cap.host, host).then_some(cap.node)
}

// Each cached wrapper owns its identity, so the address remains unique for
// as long as the wrapper is cached. Moving a node does not change this key.

/// Capture for reflected-attribute accessors. Holds the node's stable
/// identity (like every retained capture) so the accessor keeps working if
/// the node is relocated; the attribute name rides along.
#[derive(Clone, Trace, Finalize)]
struct AttrCap {
    capture: ElementCapture,
    name: JsString,
}

/// Map a content-attribute name to its reflected JS property name:
/// dashed names camelCase (`accept-charset` -> `acceptCharset`), `data-*`
/// attributes are excluded (they back `dataset` instead).
fn js_property_name(attribute: &str) -> String {
    if attribute.starts_with("data-") || attribute.contains(':') {
        return String::new();
    }
    let mut out = String::with_capacity(attribute.len());
    let mut upper = false;
    for c in attribute.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// Define a live reflected accessor for one content attribute (getter reads
/// the attribute through, setter writes it). Skips names the prototype
/// chain already provides. Used both at wrap time and when setAttribute
/// introduces a new attribute after the element was wrapped.
fn define_reflected_accessor(
    obj: &JsObject,
    host: &Rc<DomHost>,
    node: NodeId,
    attr_name: &str,
    prop: &str,
    ctx: &mut Context,
) -> JsResult2<()> {
    if prop.is_empty() || obj.has_property(js_string!(prop), ctx).unwrap_or(true) {
        return Ok(());
    }
    let name = js_string!(attr_name);
    let capture = ElCap::new(host.clone(), node).capture();
    let getter = nf(
        NativeFunction::from_copy_closure_with_captures(
            |_t, _args, cap: &AttrCap, _ctx| {
                let el = cap.capture.resolved();
                let value = el
                    .host
                    .doc
                    .borrow()
                    .get_attribute(el.node, &cap.name.to_std_string_escaped())
                    .unwrap_or("")
                    .to_string();
                Ok(JsValue::from(js_string!(value.as_str())))
            },
            AttrCap {
                capture: capture.clone(),
                name: name.clone(),
            },
        ),
        ctx,
    );
    let setter = nf(
        NativeFunction::from_copy_closure_with_captures(
            |_t, args: &[JsValue], cap: &AttrCap, ctx: &mut Context| {
                let el = cap.capture.resolved();
                let attr = cap.name.to_std_string_escaped();
                let value = trusted_attribute_value(&el, &attr, args.get_or_undefined(0), ctx)?;
                let el = after_conversion(&el)?;
                el.host.doc.borrow_mut().set_attribute(
                    el.node,
                    &cap.name.to_std_string_escaped(),
                    &value,
                );
                el.host.mark_dirty();
                shadow::schedule_slot_changes(&el.host, ctx);
                Ok(JsValue::undefined())
            },
            AttrCap { capture, name },
        ),
        ctx,
    );
    define_accessor(obj, prop, getter, Some(setter), ctx)
}

#[derive(Default)]
struct StableNodes(RefCell<BTreeMap<usize, JsObject>>);

/// Wrap a DOM node (element or text) as a JS object with element methods.
pub fn element_obj(host: &Rc<DomHost>, node: NodeId, ctx: &mut Context) -> JsResult2<JsObject> {
    if !host.doc.borrow().is_live_node(node) {
        return Err(JsNativeError::typ().with_message("Node is not owned by this document").into());
    }
    let cap = ElCap::new(host.clone(), node);
    let key = Rc::as_ptr(&cap.identity) as usize;
    if let Some(cached) = ctx.get_data::<StableNodes>().and_then(|nodes| nodes.0.borrow().get(&key).cloned()) {
        return Ok(cached);
    }
    let object = in_document_realm(host, ctx, |ctx| build_element_object(&cap, ctx))?;
    if !ctx.has_data::<StableNodes>() {
        ctx.insert_data(StableNodes::default());
    }
    ctx.get_data::<StableNodes>().expect("stable wrapper cache").0.borrow_mut().insert(key, object.clone());
    Ok(object)
}

fn build_element_object(cap: &ElCap, ctx: &mut Context) -> JsResult2<JsObject> {
    let host = &cap.host;
    let node = cap.node;
    let metadata = metadata::Interface::for_element(&host.doc.borrow(), node);
    let is_textarea = host.doc.borrow().is_html_element(node, "textarea");
    let (
        is_dialog, has_open,
        is_form, is_label, is_input, is_select, has_labels,
    ) = {
        let doc = host.doc.borrow();
        let is_dialog = doc.is_html_element(node, "dialog");
        (
            is_dialog,
            is_dialog || doc.is_html_element(node, "details"),
            doc.is_html_element(node, "form"),
            doc.is_html_element(node, "label"),
            doc.is_html_element(node, "input"),
            doc.is_html_element(node, "select"),
            doc.is_labelable(node) || doc.is_html_element(node, "input"),
        )
    };
    if metadata == Some(metadata::Interface::Image) {
        host.script_images.borrow_mut().insert(node);
    }
    let is_fragment = host.doc.borrow().is_document_fragment(node);
    let prototype = if is_fragment {
        Some(shadow::prototype(ctx, host.doc.borrow().shadow_host(node).is_some()))
    } else {
        metadata
            .and_then(|interface| interface.prototype(ctx))
            .or_else(|| {
                // Generic elements root at HTMLElement.prototype, non-element nodes
                // at Node.prototype, so `instanceof` walks the DOM chain.
                let realm_data = ctx.realm().host_defined();
                let protos = realm_data.get::<metadata::DomPrototypes>()?;
                Some(match host.doc.borrow().kind(node) {
                    NodeKind::Element { .. } => protos.html_element.clone(),
                    NodeKind::Text { .. } | NodeKind::Cdata { .. } => protos.text.clone(),
                    NodeKind::ProcessingInstruction { .. } => protos.processing_instruction.clone(),
                    NodeKind::Comment { .. } => protos.comment.clone(),
                    NodeKind::Doctype { .. } => protos.document_type.clone(),
                    _ => protos.node.clone(),
                })
            })
    };
    let data = ElementData { identity: cap.identity.clone() };
    // a shared shape keeps the property table once for all alike wrappers,
    // where `from_proto_and_data` would give each wrapper a copy
    let obj = match prototype {
        Some(prototype) => boa_engine::object::ObjectInitializer::with_native_data_and_proto(data, prototype, ctx).build(),
        None => JsObject::from_proto_and_data(None, data),
    };
    if matches!(host.doc.borrow().kind(node), NodeKind::Text { .. } | NodeKind::Cdata { .. }) {
        shadow::install_text_slot_getter(&obj, ctx)?;
    }
    // Reflect content attributes as live JS accessors (hreflang, rel, ...),
    // so scripts can read/write them without getAttribute. Defined before
    // the method chain below so real accessors (id, title, ...) win, and
    // skipping names the prototype chain already provides (sandbox, open,
    // colspan, ... are reflected there). Getters read the attribute through,
    // so setAttribute/removeAttribute need no sync.
    {
        let doc = host.doc.borrow();
        if let Some(attrs) = doc.attributes(node) {
            for attr in attrs {
                if attr.prefix.is_some() {
                    continue;
                }
                if attr.name.starts_with("on") {
                    continue;
                }
                let prop = js_property_name(&attr.name);
                if (is_select || is_form) && matches!(PropertyKey::from(JsString::from(prop.as_str())), PropertyKey::Index(_)) {
                    continue;
                }
                let _ = define_reflected_accessor(&obj, host, node, &attr.name, &prop, ctx);
            }
        }
    }
    {
        let obj = &obj;
        let mut add = |name: &str,
                       f: fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult2<JsValue>| {
            let function = shared_native(f, ctx);
            obj.create_data_property_or_throw(js_string!(name), function, ctx)
        };
        // a processing instruction has attributes of its own, read from its data
        if !matches!(host.doc.borrow().kind(node), NodeKind::ProcessingInstruction { .. }) {
            add("getAttribute", el_get_attribute)?;
            add("setAttribute", el_set_attribute)?;
            add("setAttributeNS", el_set_attribute_ns)?;
            add("getAttributeNS", el_get_attribute_ns)?;
            add("hasAttribute", el_has_attribute)?;
            add("removeAttribute", el_remove_attribute)?;
        }
        add("appendChild", el_append_child)?;
        add("removeChild", el_remove_child)?;
        add("insertBefore", el_insert_before)?;
        add("addEventListener", el_add_event_listener)?;
        add("removeEventListener", el_remove_event_listener)?;
        add("dispatchEvent", el_dispatch_event)?;
        add("querySelectorAll", el_query_selector_all)?;
        add("querySelector", el_query_selector)?;
        add("matches", el_matches)?;
        add("closest", el_closest)?;
        add("getElementsByTagName", el_get_elements_by_tag_name)?;
        add("getElementsByClassName", el_get_elements_by_class_name)?;
        add("getElementsByTagNameNS", el_get_elements_by_tag_name_ns)?;
        add("cloneNode", el_clone_node)?;
        add("contains", el_contains)?;
        if !host.doc.borrow().is_element(node) {
            add("remove", el_remove)?;
        }
        add("getBoundingClientRect", geometry::bounding_client_rect)?;
        add("getClientRects", geometry::client_rects)?;
        if host.doc.borrow().is_element(node) {
            add("scroll", geometry::element_scroll_to)?;
            add("scrollTo", geometry::element_scroll_to)?;
            add("scrollBy", geometry::element_scroll_by)?;
            add("scrollIntoView", geometry::scroll_into_view)?;
        }
        add("focus", el_focus)?;
        add("blur", el_blur)?;
        add("click", el_click)?;
    }

    {
        let obj = &obj;
        let mut accessor = |name: &str,
                            get: fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult2<JsValue>,
                            set: Option<
            fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult2<JsValue>,
        >| {
            let mut b = PropertyDescriptor::builder()
                .get(shared_native(get, ctx))
                .enumerable(true)
                .configurable(true);
            if let Some(s) = set {
                b = b.set(shared_native(s, ctx));
            }
            obj.define_property_or_throw(js_string!(name), b.build(), ctx)
        };
        accessor("id", el_get_id, Some(el_set_id))?;
        if host.doc.borrow().element_namespace(node) == Some(&donnatella_dom::Namespace::Html) {
            accessor("dir", el_get_dir, Some(el_set_dir))?;
        }
        if matches!(host.doc.borrow().element_namespace(node),
            Some(donnatella_dom::Namespace::Html | donnatella_dom::Namespace::Svg | donnatella_dom::Namespace::MathMl))
        {
            accessor("nonce", el_get_nonce, Some(el_set_nonce))?;
        }
        accessor("className", el_get_class_name, Some(el_set_class_name))?;
        accessor("tagName", el_get_tag_name, None)?;
        accessor("localName", el_get_local_name, None)?;
        accessor("namespaceURI", el_get_namespace_uri, None)?;
        accessor("prefix", el_get_prefix, None)?;
        accessor("textContent", el_get_text_content, Some(el_set_text_content))?;
        if host.doc.borrow().is_html_element(node, "script") {
            accessor("innerText", el_get_text_content, Some(el_set_text_content))?;
        }
        accessor("innerHTML", el_get_inner_html, Some(el_set_inner_html))?;
        accessor("outerHTML", el_get_outer_html, None)?;
        accessor("parentNode", el_get_parent, None)?;
        accessor("parentElement", el_get_parent_element, None)?;
        accessor("childNodes", el_get_child_nodes, None)?;
        accessor("children", el_get_children, None)?;
        accessor("childElementCount", el_get_child_element_count, None)?;
        accessor("firstChild", el_get_first_child, None)?;
        accessor("lastChild", el_get_last_child, None)?;
        accessor("firstElementChild", el_get_first_element_child, None)?;
        accessor("lastElementChild", el_get_last_element_child, None)?;
        accessor("nextSibling", el_get_next_sibling, None)?;
        accessor("previousSibling", el_get_prev_sibling, None)?;
        accessor("nextElementSibling", el_get_next_element_sibling, None)?;
        accessor("previousElementSibling", el_get_prev_element_sibling, None)?;
        accessor("nodeType", el_get_node_type, None)?;
        accessor("nodeName", el_get_node_name, None)?;
        accessor("nodeValue", el_get_node_value, Some(el_set_node_value))?;
        if host.doc.borrow().character_data(node).is_some() {
            accessor("data", el_get_node_value, Some(el_set_character_data))?;
        }
        accessor("ownerDocument", el_get_owner_document, None)?;
        accessor("baseURI", el_get_base_uri, None)?;
        accessor("classList", el_get_class_list, Some(el_set_class_list))?;
        accessor("style", el_get_style, Some(el_set_style))?;
        if !is_textarea && !matches!(metadata, Some(metadata::Interface::Data | metadata::Interface::Param
            | metadata::Interface::ListItem | metadata::Interface::Button | metadata::Interface::Output
            | metadata::Interface::Progress | metadata::Interface::Meter | metadata::Interface::Option)) {
            accessor("value", el_get_value, Some(el_set_value))?;
        }
        if is_input || is_select || is_textarea
            || matches!(metadata, Some(metadata::Interface::Object | metadata::Interface::Button | metadata::Interface::Fieldset)) {
            accessor("form", output::form, None)?;
        }
        if metadata == Some(metadata::Interface::Fieldset) {
            accessor("elements", table::form_elements, None)?;
        }
        if is_label {
            accessor("control", el_get_labeled_control, None)?;
            accessor("form", el_get_label_form, None)?;
        }
        if has_labels && !matches!(metadata, Some(metadata::Interface::Output | metadata::Interface::Progress | metadata::Interface::Meter)) {
            accessor("labels", table::labels, None)?;
        }
        if metadata == Some(metadata::Interface::Legend) {
            accessor("form", el_get_legend_form, None)?;
        }
        if is_input {
            accessor("list", el_get_datalist, None)?;
            accessor("files", file_list::get, Some(file_list::set))?;
        }
        if is_input || is_select || is_textarea {
            accessor("required", el_get_required, Some(el_set_required))?;
        }
        if is_input || is_select {
            accessor("multiple", el_get_multiple, Some(el_set_multiple))?;
        }
        if is_input || is_textarea {
            accessor("readOnly", el_get_read_only, Some(el_set_read_only))?;
        }
        if is_input {
            accessor("checked", el_get_checked, Some(el_set_checked))?;
            accessor("defaultChecked", el_get_default_checked, Some(el_set_default_checked))?;
            accessor("indeterminate", el_get_indeterminate, Some(el_set_indeterminate))?;
        }
        accessor("oncommand", command_event::get_handler, Some(command_event::set_handler))?;
        if is_dialog {
            accessor("onclose", el_get_dialog_close, Some(el_set_dialog_close))?;
            accessor("oncancel", el_get_dialog_cancel, Some(el_set_dialog_cancel))?;
            accessor("onbeforetoggle", el_get_before_toggle, Some(el_set_before_toggle))?;
        }
        if has_open {
            accessor("ontoggle", el_get_toggle, Some(el_set_toggle))?;
        }
        if !matches!(metadata, Some(metadata::Interface::Button | metadata::Interface::Fieldset
            | metadata::Interface::Link | metadata::Interface::Style | metadata::Interface::OptGroup | metadata::Interface::Option)) {
            accessor("disabled", el_get_disabled, Some(el_set_disabled))?;
        }
        if !matches!(metadata, Some(metadata::Interface::Base | metadata::Interface::Link
            | metadata::Interface::Anchor | metadata::Interface::Area)) {
            accessor("href", el_get_href, Some(el_set_href))?;
        }
        if !matches!(metadata, Some(metadata::Interface::Embed | metadata::Interface::IFrame | metadata::Interface::Frame
            | metadata::Interface::Audio | metadata::Interface::Video | metadata::Interface::Source | metadata::Interface::Track
            | metadata::Interface::Input | metadata::Interface::Script | metadata::Interface::Image)) {
            accessor("src", el_get_src, Some(el_set_src))?;
        }
        if metadata == Some(metadata::Interface::Input) {
            accessor("width", el_get_image_width, Some(el_set_image_width))?;
            accessor("height", el_get_image_height, Some(el_set_image_height))?;
        }
        if matches!(metadata, Some(metadata::Interface::Input | metadata::Interface::Link | metadata::Interface::Style | metadata::Interface::IFrame | metadata::Interface::Frame)) {
            accessor("onload", el_get_resource_load, Some(el_set_resource_load))?;
            accessor("onerror", el_get_resource_error, Some(el_set_resource_error))?;
        }

        if !matches!(metadata, Some(metadata::Interface::IFrame | metadata::Interface::Frame | metadata::Interface::Applet
            | metadata::Interface::Form | metadata::Interface::Button | metadata::Interface::Fieldset
            | metadata::Interface::Output | metadata::Interface::Anchor | metadata::Interface::Map
            | metadata::Interface::Details | metadata::Interface::Image)) {
            accessor("name", el_get_name, Some(el_set_name))?;
        }
        if is_form {
            accessor("onreset", output::get_reset_handler, Some(output::set_reset_handler))?;
        }
        if metadata == Some(metadata::Interface::Fieldset) {
            accessor("type", el_get_fieldset_type, None)?;
        } else if !is_textarea && !is_select && !matches!(metadata, Some(metadata::Interface::OrderedList | metadata::Interface::UnorderedList
            | metadata::Interface::ListItem | metadata::Interface::Source | metadata::Interface::Button
            | metadata::Interface::Link | metadata::Interface::Style | metadata::Interface::Script
            | metadata::Interface::Output | metadata::Interface::Anchor | metadata::Interface::Area
            | metadata::Interface::Input)) {
            accessor("type", el_get_type, Some(el_set_type))?;
        }
        if host.doc.borrow().template_content(node).is_some() {
            accessor("content", el_get_template_content, None)?;
        }
        accessor("title", el_get_title, Some(el_set_title))?;
        if host.doc.borrow().element_namespace(node) == Some(&Namespace::Html) {
            for (name, get) in [
                ("offsetWidth", geometry::offset_width as ElementGetter),
                ("offsetHeight", geometry::offset_height),
                ("offsetLeft", geometry::offset_left),
                ("offsetTop", geometry::offset_top),
                ("offsetParent", geometry::offset_parent),
            ] {
                accessor(name, get, None)?;
            }
        }
        for (name, get) in [
            ("clientWidth", geometry::client_width as ElementGetter),
            ("clientHeight", geometry::client_height),
            ("clientLeft", geometry::client_left),
            ("clientTop", geometry::client_top),
            ("scrollWidth", geometry::scroll_width),
            ("scrollHeight", geometry::scroll_height),
        ] {
            accessor(name, get, None)?;
        }
        accessor("scrollLeft", geometry::scroll_left, Some(geometry::set_scroll_left))?;
        accessor("scrollTop", geometry::scroll_top, Some(geometry::set_scroll_top))?;
    }
    if matches!(host.doc.borrow().kind(node), NodeKind::Doctype { .. }) {
        install_doctype_properties(&obj, cap, ctx)?;
    }
    if is_input || is_select || is_textarea
        || matches!(metadata, Some(metadata::Interface::Button | metadata::Interface::Fieldset | metadata::Interface::Object)) {
        validation::install(&obj, cap, is_input, ctx)?;
    }
    if is_select {
        table::install_select_collections(&obj, cap, ctx)?;
    }
    let obj = if is_select || is_form { table::indexed_proxy(obj, ctx)? } else { obj };
    Ok(obj)
}

// ---- element methods -------------------------------------------------------

fn el_get_attribute(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    let cap = &cap.current();
    let doc = cap.host.doc.borrow();
    Ok(match doc.get_attribute(cap.node, &name) {
        Some(v) => JsValue::from(JsString::from(v)),
        None => JsValue::null(),
    })
}

fn el_set_attribute(this: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    let cap = &cap.current();
    let value = trusted_attribute_value(cap, &name, args.get_or_undefined(1), ctx)?;
    let cap = &after_conversion(cap)?;
    let track_source = text_tracks::loading::attribute_source(cap, &name);
    {
        let mut doc = cap.host.doc.borrow_mut();
        doc.set_attribute(cap.node, &name, &value);
        donnatella_css::color_input_attribute_changed(&mut doc, cap.node, &name);
    }
    // An attribute introduced after the element was wrapped gets its
    // reflected accessor defined now (attributes present at wrap time were
    // handled in element_obj).
    let lowered = name.to_ascii_lowercase();
    cap.host.observe_refresh_meta(cap.node, &lowered);
    if let Some(kind) = lowered.strip_prefix("on") {
        cap.host.clear_element_handler(cap.node, kind);
    } else if let Some(obj) = this.as_object() {
        let prop = js_property_name(&lowered);
        let _ = define_reflected_accessor(&obj, &cap.host, cap.node, &lowered, &prop, ctx);
    }
    crate::canvas::attribute_changed(cap, &name);
    invalidate_image_request(cap, &name);
    text_tracks::loading::source_changed(cap, track_source, ctx)?;
    cap.host.mark_dirty();
    if lowered == "src" {
        crate::script::changed(&cap.host, cap.node, ctx)?;
    }
    Ok(JsValue::undefined())
}

// Conversion can run user code, including adoption into a different document.
// Always resolve the live node again before writing to its arena.
fn after_conversion(cap: &ElCap) -> JsResult2<ElCap> {
    let current = cap.current();
    if !Rc::ptr_eq(&current.host, &cap.host) && current.host.doc.borrow().policy.requires_trusted_types() {
        return Err(JsNativeError::typ().with_message("Trusted Types target changed during conversion").into());
    }
    Ok(current)
}

fn trusted_attribute_value(cap: &ElCap, name: &str, value: &JsValue, ctx: &mut Context) -> JsResult2<String> {
    let lower = name.to_ascii_lowercase();
    let kind = if lower.starts_with("on") {
        Some("TrustedScript")
    } else if lower == "srcdoc" && cap.host.doc.borrow().is_html_element(cap.node, "iframe") {
        Some("TrustedHTML")
    } else if lower == "src" && cap.host.doc.borrow().is_html_element(cap.node, "script") {
        Some("TrustedScriptURL")
    } else {
        None
    };
    if let Some(kind) = kind {
        crate::trusted_types::convert(&cap.host, value, kind, &format!("Element {name}"), ctx)
    } else {
        Ok(value.to_string(ctx)?.to_std_string_escaped())
    }
}

fn el_set_attribute_ns(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let [namespace, name, value, ..] = args else {
        return Err(JsNativeError::typ().with_message("setAttributeNS requires three arguments").into());
    };
    let namespace = nullable_namespace(namespace, ctx)?;
    let name = name.to_string(ctx)?.to_std_string_escaped();
    let (local, namespace, prefix) = parse_namespace_name(namespace, &name, ctx)?;
    let namespace = (!namespace.as_str().is_empty()).then_some(namespace);
    let cap = cap.current();
    let value = if namespace.is_none() { trusted_attribute_value(&cap, local, value, ctx)? }
        else { value.to_string(ctx)?.to_std_string_escaped() };
    let cap = after_conversion(&cap)?;
    if !cap.host.doc.borrow().is_element(cap.node) || cap.host.doc.borrow().is_document_fragment(cap.node) {
        return Err(JsNativeError::typ().with_message("setAttributeNS requires an Element").into());
    }
    let is_ordinary = namespace.is_none();
    let track_source = if is_ordinary { text_tracks::loading::attribute_source(&cap, local) } else { None };
    let mut doc = cap.host.doc.borrow_mut();
    doc.set_attribute_ns(cap.node, donnatella_dom::Attribute {
        name: local.into(), prefix, namespace, value,
    });
    if is_ordinary {
        donnatella_css::color_input_attribute_changed(&mut doc, cap.node, local);
    }
    drop(doc);
    if is_ordinary {
        cap.host.observe_refresh_meta(cap.node, local);
        if let Some(kind) = local.strip_prefix("on") {
            cap.host.clear_element_handler(cap.node, kind);
        }
        crate::canvas::attribute_changed(&cap, local);
        invalidate_image_request(&cap, local);
    }
    text_tracks::loading::source_changed(&cap, track_source, ctx)?;
    cap.host.mark_dirty();
    if is_ordinary && local == "src" {
        crate::script::changed(&cap.host, cap.node, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn el_get_attribute_ns(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let [namespace, local, ..] = args else {
        return Err(JsNativeError::typ().with_message("getAttributeNS requires two arguments").into());
    };
    let namespace = nullable_namespace(namespace, ctx)?;
    let local = local.to_string(ctx)?.to_std_string_escaped();
    let cap = cap.current();
    let doc = cap.host.doc.borrow();
    let value = doc.attributes(cap.node).into_iter().flatten().find(|attr| {
        attr.name == local && attr.namespace.as_ref().map_or("", Namespace::as_str) == namespace
    });
    Ok(value.map_or_else(JsValue::null, |attr| JsString::from(attr.value.as_str()).into()))
}

fn el_has_attribute(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    let cap = &cap.current();
    let exists = cap.host.doc.borrow().has_attribute(cap.node, &name);
    Ok(JsValue::from(exists))
}

fn el_remove_attribute(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    let cap = &cap.current();
    let track_source = text_tracks::loading::attribute_source(cap, &name);
    if cap.host.doc.borrow_mut().remove_attribute(cap.node, &name) {
        if let Some(kind) = name.to_ascii_lowercase().strip_prefix("on") {
            cap.host.clear_element_handler(cap.node, kind);
        }
        donnatella_css::color_input_attribute_changed(&mut cap.host.doc.borrow_mut(), cap.node, &name);
        crate::canvas::attribute_changed(cap, &name);
        invalidate_image_request(cap, &name);
        text_tracks::loading::source_changed(cap, track_source, ctx)?;
    }
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_append_child(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    insert_node(args, cap, None, ctx)
}

fn el_remove_child(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let child = args.first().and_then(|arg| node_location(arg, ctx))
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a Node"))?;
    if !Rc::ptr_eq(&child.host, &cap.host) || cap.host.doc.borrow().is_document_node(child.node)
        || cap.host.doc.borrow().parent(child.node) != Some(cap.node)
    {
        return Err(crate::dom_exception::new_error("NotFoundError", "The node is not a child of the parent", ctx));
    }
    let owner_depth = node_owner_document_depth(&cap.host, child.node);
    clear_subtree_owner_document_depths(&cap.host, child.node);
    cap.host.doc.borrow_mut().remove_child(cap.node, child.node);
    set_node_owner_document_depth(&cap.host, child.node, owner_depth);
    cap.host.mark_dirty();
    Ok(args[0].clone())
}

fn el_insert_before(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    if args.len() < 2 {
        return Err(JsNativeError::typ().with_message("insertBefore requires two arguments").into());
    }
    let reference = if args[1].is_null_or_undefined() {
        None
    } else {
        Some(node_location(&args[1], ctx)
            .ok_or_else(|| JsNativeError::typ().with_message("Expected a reference Node"))?)
    };
    insert_node(args, cap, reference, ctx)
}

fn insert_node(
    args: &[JsValue], parent: &ElCap, reference: Option<NodeLocation>, ctx: &mut Context,
) -> JsResult2<JsValue> {
    let child = args.first().and_then(|arg| node_location(arg, ctx))
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a Node"))?;
    insert_location(child, parent, reference, ctx)?;
    Ok(args[0].clone())
}

fn insert_location(
    child: NodeLocation, parent: &ElCap, reference: Option<NodeLocation>, ctx: &mut Context,
) -> JsResult2<()> {
    let reference = {
        let doc = parent.host.doc.borrow();
        let source = child.host.doc.borrow();
        let same_document = Rc::ptr_eq(&child.host, &parent.host);
        let hierarchy_error = |ctx: &mut Context| crate::dom_exception::new_error(
            "HierarchyRequestError", "Cannot insert this node into the requested parent", ctx,
        );
        if !doc.is_live_node(parent.node) || !source.is_live_node(child.node)
            || !(doc.is_document_node(parent.node) || doc.is_element(parent.node))
            || doc.is_document_node(child.node)
            || (same_document && doc.is_host_including_descendant(doc.child_container(parent.node), child.node))
        {
            return Err(hierarchy_error(ctx));
        }
        if reference.as_ref().is_some_and(|reference| {
            !Rc::ptr_eq(&reference.host, &parent.host)
                || doc.parent(reference.node) != Some(doc.child_container(parent.node))
        }) {
            return Err(crate::dom_exception::new_error("NotFoundError", "Reference is not a child of the parent", ctx));
        }
        let reference = reference.map(|reference| reference.node);
        if doc.is_document_node(parent.node) {
            if !doc.can_insert_document_child_at(parent.node, (!same_document).then_some(&*source), child.node, reference) {
                return Err(hierarchy_error(ctx));
            }
        } else if matches!(source.kind(child.node), NodeKind::Doctype { .. }) {
            return Err(hierarchy_error(ctx));
        }
        reference
    };
    let node = if Rc::ptr_eq(&child.host, &parent.host) {
        child.node
    } else {
        let is_fragment = {
            let source = child.host.doc.borrow();
            let fragment = source.is_document_fragment(child.node);
            if fragment && source.children(child.node).is_empty() { return Ok(()); }
            fragment
        };
        transfer_nodes(&parent.host, child, is_fragment, ctx)?
    };
    let mut doc = parent.host.doc.borrow_mut();
    let fragment_children = doc.is_document_fragment(node).then(|| doc.children(node).to_vec());
    if reference.is_none() {
        doc.append_child(parent.node, node);
    } else {
        doc.insert_before(parent.node, node, reference);
    }
    let individual = [node];
    let inserted = fragment_children.as_deref().unwrap_or(&individual);
    parent.host.observe_refresh_subtrees(&doc, inserted);
    drop(doc);
    for &inserted_node in inserted {
        clear_subtree_owner_document_depths(&parent.host, inserted_node);
    }
    parent.host.mark_dirty();
    schedule_dom_updates(&parent.host, ctx);
    if node_owner_document_depth(&parent.host, parent.node) == 0 {
        crate::script::inserted(&parent.host, inserted, ctx)?;
        crate::script::changed(&parent.host, parent.node, ctx)?;
    }
    Ok(())
}

fn adopt_subtree(host: &Rc<DomHost>, child: NodeLocation, ctx: &mut Context) -> JsResult2<NodeId> {
    if Rc::ptr_eq(&child.host, host) {
        host.doc.borrow_mut().detach(child.node);
        host.mark_dirty();
        return Ok(child.node);
    }
    transfer_nodes(host, child, false, ctx)
}

fn transfer_nodes(
    host: &Rc<DomHost>, child: NodeLocation, fragment_children: bool, ctx: &mut Context,
) -> JsResult2<NodeId> {
    let result = {
        let mut destination = host.doc.borrow_mut();
        let mut source = child.host.doc.borrow_mut();
        if fragment_children {
            destination.transfer_fragment_children_from(&mut source, child.node)
        } else {
            destination.transfer_subtree_from(&mut source, child.node)
        }
    };
    let transfer = result.map_err(|_| {
        crate::dom_exception::new_error("HierarchyRequestError", "Cannot transfer this node", ctx)
    })?;
    host.receive_nodes(&child.host, &transfer.nodes);
    text_tracks::list_events::collect(&child.host, Some((host, &transfer.nodes)), ctx);
    child.host.mark_dirty();
    host.mark_dirty();
    schedule_dom_updates(&child.host, ctx);
    schedule_dom_updates(host, ctx);
    Ok(transfer.root)
}

fn listener_capture(options: Option<&JsValue>, ctx: &mut Context) -> JsResult2<bool> {
    match options.and_then(JsValue::as_object) {
        Some(options) => Ok(options.get(js_string!("capture"), ctx)?.to_boolean()),
        None => Ok(options.is_some_and(JsValue::to_boolean)),
    }
}

fn listener_once(options: Option<&JsValue>, ctx: &mut Context) -> JsResult2<bool> {
    match options.and_then(JsValue::as_object) {
        Some(options) => Ok(options.get(js_string!("once"), ctx)?.to_boolean()),
        None => Ok(false),
    }
}

fn register_listener(
    host: &Rc<DomHost>, node: NodeId, kind: &str, callback: &JsValue, options: Option<&JsValue>, ctx: &mut Context,
) -> JsResult2<()> {
    let capture = listener_capture(options, ctx)?;
    let once = listener_once(options, ctx)?;
    let mut passive = None;
    let mut signal = None;
    if let Some(options) = options.and_then(JsValue::as_object) {
        let value = options.get(js_string!("passive"), ctx)?;
        passive = (!value.is_undefined()).then(|| value.to_boolean());
        let value = options.get(js_string!("signal"), ctx)?;
        if !value.is_undefined() {
            let object = value.as_object()
                .ok_or_else(|| JsNativeError::typ().with_message("signal must be an AbortSignal"))?;
            if object.get(js_string!("aborted"), ctx)?.to_boolean() {
                return Ok(());
            }
            signal = Some(value);
        }
    }
    // scrolling is not held up by these on the page's outermost targets
    let passive = passive.unwrap_or_else(|| {
        matches!(kind, "touchstart" | "touchmove" | "wheel" | "mousewheel") && {
            let doc = host.doc.borrow();
            doc.is_document_node(node) || node == crate::hashchange::WINDOW_TARGET
                || Some(node) == doc.body() || Some(node) == doc.document_element()
        }
    });
    if host.has_listener(node, kind, callback, capture) {
        return Ok(());
    }
    host.add_listener(node, kind, callback.clone(), capture, once);
    host.set_listener_options(node, kind, callback, capture, passive, signal);
    Ok(())
}

fn el_add_event_listener(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let ty = arg_string(args, 0, ctx)?;
    if let Some(f) = args.get(1) {
        register_listener(&cap.host, cap.node, &ty, f, args.get(2), ctx)?;
    }
    Ok(JsValue::undefined())
}

fn el_remove_event_listener(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let ty = arg_string(args, 0, ctx)?;
    if let Some(f) = args.get(1) {
        cap.host.remove_listener(cap.node, &ty, f, listener_capture(args.get(2), ctx)?);
    }
    Ok(JsValue::undefined())
}

fn el_dispatch_event(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    if let Some(event) = args.first().and_then(JsValue::as_object) {
        return Ok(JsValue::from(crate::dispatch_event_object(ctx, &cap.host, cap.node, &event, false)?));
    }
    let ty = arg_string(args, 0, ctx)?;
    crate::dispatch_event(ctx, &cap.host, cap.node, &ty)?;
    Ok(JsValue::from(true))
}

fn el_query_selector_all(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let sel = selector_arg(args, ctx)?;
    let nodes = {
        let doc = cap.host.doc.borrow();
        select(&doc, cap.node, &sel, cap.host.focused.get())
    };
    let items = nodes
        .into_iter()
        .map(|n| node_to_js(&cap.host, n, ctx))
        .collect::<Result<Vec<_>, _>>()?;
    table::node_list(items, ctx)
}

fn el_get_elements_by_tag_name_ns(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let [namespace, local, ..] = args else {
        return Err(JsNativeError::typ().with_message("getElementsByTagNameNS requires namespace and local name").into());
    };
    let namespace = if namespace.is_null_or_undefined() {
        String::new()
    } else {
        namespace.to_string(ctx)?.to_std_string_escaped()
    };
    let local = local.to_string(ctx)?.to_std_string_escaped();
    table::tag_collection_ns(cap, namespace, local, ctx)
}

fn el_get_elements_by_class_name(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let names = arg_string(args, 0, ctx)?;
    table::class_collection(cap, &names, ctx)
}

fn el_get_elements_by_tag_name(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    table::live_list(cap, table::LiveList::TagName(name), ctx)
}

fn is_descendant(doc: &Document, node: NodeId, ancestor: NodeId) -> bool {
    let mut cur = doc.parent(node);
    while let Some(p) = cur {
        if p == ancestor {
            return true;
        }
        cur = doc.parent(p);
    }
    false
}

/// The nodes below `root` in tree order.
fn descendants(doc: &Document, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let mut stack = vec![doc.children(root).iter()];
    std::iter::from_fn(move || loop {
        match stack.last_mut()?.next() {
            Some(&node) => {
                let children = doc.children(node);
                if !children.is_empty() {
                    stack.push(children.iter());
                }
                return Some(node);
            }
            None => {
                stack.pop();
            }
        }
    })
}

fn select(doc: &Document, root: NodeId, text: &str, focused: Option<NodeId>) -> Vec<NodeId> {
    let selectors = dom_selectors(text);
    descendants(doc, root).filter(|&node| matches_any_selector(doc, node, &selectors, focused)).collect()
}

fn select_first(doc: &Document, root: NodeId, text: &str, focused: Option<NodeId>) -> Option<NodeId> {
    let selectors = dom_selectors(text);
    descendants(doc, root).find(|&node| matches_any_selector(doc, node, &selectors, focused))
}

fn dom_selectors(text: &str) -> Vec<donnatella_css::Selector> {
    donnatella_css::parse_selector_list(&donnatella_css::Tokenizer::tokenize(text))
        .unwrap_or_default()
        .into_iter()
        .filter(|selector| selector.compounds.iter().all(|compound| compound.pseudo_element.is_none()))
        .collect()
}

/// The selector text a script gave, which must be present and parse.
fn selector_arg(args: &[JsValue], ctx: &mut Context) -> JsResult2<String> {
    let text = required_string(args, ctx)?;
    // valid selectors the parser does not know yet match nothing instead
    const UNSUPPORTED: [&str; 11] = [
        ":focus-", ":scope", ":host", ":fullscreen", ":-webkit-", ":-moz-",
        "::-webkit-", "::-moz-", "::placeholder", "::part(", "::slotted(",
    ];
    let tokens = donnatella_css::Tokenizer::tokenize(&text);
    // a script cannot declare a namespace prefix, so `ns|name` names nothing
    let prefixed = tokens.windows(3).any(|three| {
        use donnatella_css::Token::{Delim, Ident};
        matches!(three, [Ident(_), Delim('|'), Ident(_) | Delim('*')])
    });
    if prefixed || donnatella_css::parse_selector_list(&tokens).is_err()
        && !UNSUPPORTED.iter().any(|known| text.contains(known))
    {
        return Err(crate::dom_exception::new_error("SyntaxError", "Not a valid selector", ctx));
    }
    Ok(text)
}

fn matches_any_selector(
    doc: &Document,
    node: NodeId,
    selectors: &[donnatella_css::Selector],
    focused: Option<NodeId>,
) -> bool {
    let state = donnatella_css::PseudoState { focus: focused == Some(node), ..Default::default() };
    selectors.iter().any(|selector| donnatella_css::matches_selector(doc, node, selector, &state))
}

// ---- element accessors ------------------------------------------------------

fn el_get_dir(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let value = doc.attributes(cap.node).into_iter().flatten()
        .find(|attribute| attribute.namespace.is_none() && attribute.name == "dir")
        .map(|attribute| attribute.value.to_ascii_lowercase()).unwrap_or_default();
    let value = if matches!(value.as_str(), "ltr" | "rtl" | "auto") { value } else { String::new() };
    Ok(JsValue::from(JsString::from(value)))
}

fn el_set_dir(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_set_attr_string("dir", args, cap, ctx)
}

fn el_get_nonce(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(doc.nonce(cap.node).unwrap_or(""))))
}

fn el_set_nonce(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let value = arg_string(args, 0, ctx)?;
    let cap = &cap.current();
    cap.host.doc.borrow_mut().set_nonce(cap.node, value);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_get_id(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(
        doc.get_attribute(cap.node, "id").unwrap_or(""),
    )))
}

fn el_set_id(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let v = arg_string(args, 0, ctx)?;
    let cap = &cap.current();
    cap.host.doc.borrow_mut().set_attribute(cap.node, "id", &v);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_get_class_name(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(
        doc.get_attribute(cap.node, "class").unwrap_or(""),
    )))
}

fn el_set_class_name(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let v = arg_string(args, 0, ctx)?;
    let cap = &cap.current();
    cap.host.doc.borrow_mut().set_attribute(cap.node, "class", &v);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_get_tag_name(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsString::from(node_name_of(&doc, cap.node)).into())
}

fn el_get_local_name(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsString::from(cap.host.doc.borrow().element_name(cap.node).unwrap_or("")).into())
}
fn el_get_namespace_uri(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let uri = doc.element_namespace(cap.node).map(Namespace::as_str).unwrap_or("");
    if uri.is_empty() { Ok(JsValue::null()) } else { Ok(JsString::from(uri).into()) }
}
fn el_get_prefix(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    match doc.kind(cap.node) {
        NodeKind::Element { prefix: Some(prefix), .. } => Ok(JsString::from(prefix.as_str()).into()),
        _ => Ok(JsValue::null()),
    }
}

fn el_get_text_content(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let target = doc.child_container(cap.node);
    if let Some(data) = doc.character_data(target) {
        return Ok(JsString::from(data).into());
    }
    Ok(JsValue::from(JsString::from(doc.text_content(target))))
}

fn el_set_text_content(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = &cap.current();
    let v = if cap.host.doc.borrow().is_html_element(cap.node, "script") {
        crate::trusted_types::convert(&cap.host, args.get_or_undefined(0), "TrustedScript", "HTMLScriptElement textContent", ctx)?
    } else { match args.first() {
        Some(value) if value.is_null() => String::new(),
        _ => arg_string(args, 0, ctx)?,
    }};
    let cap = &after_conversion(cap)?;
    data_will_be_replaced(cap, &v, ctx)?;
    cap.host.doc.borrow_mut().set_text_content(cap.node, &v);
    if cap.host.doc.borrow().is_html_element(cap.node, "script") && cap.host.doc.borrow().policy.requires_trusted_types() {
        cap.host.trusted_script_text.borrow_mut().insert(cap.node, v);
    }
    cap.host.mark_dirty();
    crate::script::text_changed(&cap.host, cap.node, ctx)?;
    Ok(JsValue::undefined())
}

fn el_get_inner_html(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let mut s = String::new();
    let target = doc.child_container(cap.node);
    for &c in doc.children(target) {
        donnatella_dom::serialize_node(&doc, c, &mut s);
    }
    Ok(JsValue::from(JsString::from(s)))
}

fn el_set_inner_html(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = &cap.current();
    let kind = if cap.host.doc.borrow().is_html_element(cap.node, "script") { "TrustedScript" } else { "TrustedHTML" };
    let html = crate::trusted_types::convert(&cap.host, args.get_or_undefined(0), kind, "Element innerHTML", ctx)?;
    let cap = &after_conversion(cap)?;
    replace_inner_html(cap, &html, false);
    if kind == "TrustedScript" && cap.host.doc.borrow().policy.requires_trusted_types() {
        cap.host.trusted_script_text.borrow_mut().insert(cap.node, html);
    }
    crate::script::text_changed(&cap.host, cap.node, ctx)?;
    Ok(JsValue::undefined())
}

fn replace_inner_html(cap: &ElCap, html: &str, allow_shadow_roots: bool) {
    let mut doc = cap.host.doc.borrow_mut();
    doc.remove_children(cap.node);
    let context = doc.shadow_host(cap.node).unwrap_or(cap.node);
    let name = doc.element_name(context).unwrap_or("div").to_owned();
    if allow_shadow_roots {
        donnatella_html::parse_fragment_with_shadow_roots(&mut doc, cap.node, &name, html);
    } else {
        donnatella_html::parse_fragment_into(&mut doc, cap.node, &name, html);
    }
    cap.host.observe_refresh_subtrees(&doc, &[cap.node]);
    drop(doc);
    cap.host.mark_dirty();
}

fn el_get_template_content(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let content = cap.host.doc.borrow().template_content(cap.node);
    match content {
        Some(node) => node_to_js(&cap.host, node, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_parent(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    match doc.parent(cap.node) {
        Some(parent) if cap.host.doc.borrow().is_document_node(parent) => {
            let depth = node_owner_document_depth(&cap.host, parent);
            document_object_at_depth(&cap.host, depth, ctx).map(JsValue::from)
        }
        Some(p) => node_to_js(&cap.host, p, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_child_nodes(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    table::live_list(cap, table::LiveList::ChildNodes, ctx)
}

fn el_get_first_child(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    match doc.first_child(cap.node) {
        Some(c) => node_to_js(&cap.host, c, ctx),
        None => Ok(JsValue::null()),
    }
}

/// `el.style`, backed by the `style` attribute.
fn el_get_style(t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let element = t.as_object().ok_or_else(|| JsNativeError::typ().with_message("Invalid style receiver"))?;
    crate::style::object(&element, cap, ctx)
}

fn el_set_style(t: &JsValue, args: &[JsValue], _cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let element = t.as_object().ok_or_else(|| JsNativeError::typ().with_message("Invalid style receiver"))?;
    let style = element.get(js_string!("style"), ctx)?.as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Element style is not an object"))?;
    style.set(js_string!("cssText"), args.get_or_undefined(0).clone(), false, ctx)?;
    Ok(JsValue::undefined())
}

// ---- extended element surface ----------------------------------------------

fn install_doctype_properties(object: &JsObject, cap: &ElCap, ctx: &mut Context) -> JsResult2<()> {
    for key in ["name", "publicId", "systemId"] {
        let get = NativeFunction::from_copy_closure_with_captures(
            move |_, _, capture: &ElementCapture, _| {
                let cap = capture.resolved();
                let doc = cap.host.doc.borrow();
                let NodeKind::Doctype { name, public_id, system_id, .. } = doc.kind(cap.node) else {
                    return Ok(js_string!("").into());
                };
                let value = match key {
                    "name" => name,
                    "publicId" => public_id.as_deref().unwrap_or(""),
                    _ => system_id.as_deref().unwrap_or(""),
                };
                Ok(js_string!(value).into())
            },
            cap.capture(),
        );
        let get = nf(get, ctx);
        define_accessor(object, key, get, None, ctx)?;
    }
    Ok(())
}

fn node_type_of(doc: &Document, id: NodeId) -> i64 {
    match doc.kind(id) {
        NodeKind::Transferred => 0,
        NodeKind::Document => 9,
        NodeKind::Doctype { .. } => 10,
        NodeKind::Element { name, .. } if name == "#document-fragment" => 11,
        NodeKind::Element { .. } => 1,
        NodeKind::Text { .. } => 3,
        NodeKind::Cdata { .. } => 4,
        NodeKind::Comment { .. } => 8,
        NodeKind::ProcessingInstruction { .. } => 7,
    }
}

fn node_name_of(doc: &Document, id: NodeId) -> String {
    match doc.kind(id) {
        NodeKind::Transferred => "#transferred".to_string(),
        NodeKind::Document => "#document".to_string(),
        NodeKind::Doctype { name, .. } => name.clone(),
        NodeKind::Element { name, prefix, namespace, .. } => {
            if name == "#document-fragment" {
                name.clone()
            } else {
                let qualified = prefix.as_ref().map_or_else(|| name.clone(), |p| format!("{p}:{name}"));
                if *namespace == Namespace::Html && !doc.is_xml { qualified.to_ascii_uppercase() } else { qualified }
            }
        }
        NodeKind::Text { .. } => "#text".to_string(),
        NodeKind::Cdata { .. } => "#cdata-section".to_string(),
        NodeKind::Comment { .. } => "#comment".to_string(),
        NodeKind::ProcessingInstruction { target, .. } => target.clone(),
    }
}

fn element_children(doc: &Document, id: NodeId) -> Vec<NodeId> {
    doc.children(id)
        .iter()
        .copied()
        .filter(|&c| doc.is_element(c))
        .collect()
}

fn sibling_element(doc: &Document, id: NodeId, next: bool) -> Option<NodeId> {
    let mut cur = if next { doc.next_sibling(id) } else { doc.prev_sibling(id) }?;
    loop {
        if doc.is_element(cur) {
            return Some(cur);
        }
        cur = if next { doc.next_sibling(cur) } else { doc.prev_sibling(cur) }?;
    }
}

fn el_get_node_type(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(node_type_of(&doc, cap.node) as i64))
}

fn el_get_node_name(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(node_name_of(&doc, cap.node))))
}

fn el_get_node_value(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().character_data(cap.node)
        .map_or_else(JsValue::null, |data| JsString::from(data).into()))
}

fn el_set_node_value(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.host.doc.borrow().character_data(cap.node).is_some() {
        el_set_text_content(&JsValue::undefined(), args, cap, ctx)?;
    }
    Ok(JsValue::undefined())
}

/// The `range.js` function that moves live ranges when a node's data is replaced.
#[derive(Trace, Finalize, JsData)]
pub(crate) struct DataReplacedHook(pub(crate) JsObject);

fn data_will_be_replaced(cap: &ElCap, data: &str, ctx: &mut Context) -> JsResult2<()> {
    let Some(hook) = ctx.realm().host_defined().get::<DataReplacedHook>().map(|hook| hook.0.clone()) else {
        return Ok(());
    };
    let Some(old_length) = cap.host.doc.borrow().character_data(cap.node).map(|old| old.encode_utf16().count()) else {
        return Ok(());
    };
    let node = node_to_js(&cap.host, cap.node, ctx)?;
    let lengths = [old_length as u32, data.encode_utf16().count() as u32];
    hook.call(&JsValue::undefined(), &[node, lengths[0].into(), lengths[1].into()], ctx)?;
    Ok(())
}

fn el_set_character_data(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let data = arg_string(args, 0, ctx)?;
    let cap = &cap.current();
    data_will_be_replaced(cap, &data, ctx)?;
    cap.host.doc.borrow_mut().set_text_content(cap.node, &data);
    cap.host.mark_dirty();
    crate::script::text_changed(&cap.host, cap.node, ctx)?;
    Ok(JsValue::undefined())
}

fn el_get_owner_document(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.host.doc.borrow().is_document_node(cap.node) {
        return Ok(JsValue::null());
    }
    let depth = node_owner_document_depth(&cap.host, cap.node);
    document_object_at_depth(&cap.host, depth, ctx).map(JsValue::from)
}

fn el_get_children(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    table::live_list(cap, table::LiveList::Children, ctx)
}

fn el_get_child_element_count(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let count = doc.children(cap.node).iter().filter(|&&child| doc.is_element(child)).count();
    Ok((count as u32).into())
}

fn el_get_first_element_child(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let first = element_children(&cap.host.doc.borrow(), cap.node).into_iter().next();
    match first {
        Some(n) => node_to_js(&cap.host, n, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_last_element_child(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let last = element_children(&cap.host.doc.borrow(), cap.node).pop();
    match last {
        Some(n) => node_to_js(&cap.host, n, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_next_element_sibling(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    match sibling_element(&cap.host.doc.borrow(), cap.node, true) {
        Some(n) => node_to_js(&cap.host, n, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_prev_element_sibling(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    match sibling_element(&cap.host.doc.borrow(), cap.node, false) {
        Some(n) => node_to_js(&cap.host, n, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_parent_element(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    match doc.parent(cap.node) {
        Some(p) if doc.is_element(p) => node_to_js(&cap.host, p, ctx),
        _ => Ok(JsValue::null()),
    }
}

fn el_get_last_child(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    match doc.last_child(cap.node) {
        Some(c) => node_to_js(&cap.host, c, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_next_sibling(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    match doc.next_sibling(cap.node) {
        Some(c) => node_to_js(&cap.host, c, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_prev_sibling(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    match doc.prev_sibling(cap.node) {
        Some(c) => node_to_js(&cap.host, c, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_outer_html(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let mut s = String::new();
    donnatella_dom::serialize_node(&doc, cap.node, &mut s);
    Ok(JsValue::from(JsString::from(s)))
}

fn el_clone_node(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.host.doc.borrow().shadow_host(cap.node).is_some() {
        return Err(crate::dom_exception::new_error("NotSupportedError", "A ShadowRoot cannot be cloned directly", ctx));
    }
    let deep = args.get(0).map(|v| v.to_boolean()).unwrap_or(false);
    let n = cap.host.doc.borrow_mut().clone_node(cap.node, deep);
    cap.host.mark_dirty();
    node_to_js(&cap.host, n, ctx)
}

/// DOM DocumentPosition bits: PRECEDING=2, FOLLOWING=4, CONTAINS=8,
/// CONTAINED_BY=16, DISCONNECTED=1.
fn el_contains(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let other = args.get(0).and_then(|value| js_to_node_in(value, &cap.host, ctx));
    let doc = cap.host.doc.borrow();
    let r = match other {
        Some(b) => b == cap.node || is_descendant(&doc, b, cap.node),
        None => false,
    };
    Ok(JsValue::from(r))
}

fn el_remove(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let owner_depth = node_owner_document_depth(&cap.host, cap.node);
    clear_subtree_owner_document_depths(&cap.host, cap.node);
    let mut doc = cap.host.doc.borrow_mut();
    if let Some(p) = doc.parent(cap.node) {
        doc.remove_child(p, cap.node);
    }
    drop(doc);
    set_node_owner_document_depth(&cap.host, cap.node, owner_depth);
    cap.host.mark_dirty();
    schedule_dom_updates(&cap.host, ctx);
    Ok(JsValue::undefined())
}

fn el_query_selector(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let sel = selector_arg(args, ctx)?;
    let found = select_first(&cap.host.doc.borrow(), cap.node, &sel, cap.host.focused.get());
    match found {
        Some(n) => node_to_js(&cap.host, n, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_matches(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let sel = selector_arg(args, ctx)?;
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(matches_any_selector(&doc, cap.node, &dom_selectors(&sel), cap.host.focused.get())))
}

fn el_closest(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let sel = selector_arg(args, ctx)?;
    let doc = cap.host.doc.borrow();
    let selectors = dom_selectors(&sel);
    let mut cur = Some(cap.node);
    while let Some(n) = cur {
        if matches_any_selector(&doc, n, &selectors, cap.host.focused.get()) {
            return node_to_js(&cap.host, n, ctx);
        }
        cur = doc.parent(n);
    }
    Ok(JsValue::null())
}


fn el_noop(_t: &JsValue, _a: &[JsValue], _cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::undefined())
}

fn el_click(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.host.doc.borrow().form_control_disabled(cap.node) || cap.identity.click_in_progress.replace(true) {
        return Ok(JsValue::undefined());
    }
    let result = activate_click(cap, ctx);
    cap.identity.click_in_progress.set(false);
    result
}

fn activate_click(cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let targets = ActivationTargets::of(cap, true);
    if !crate::dispatch_click(ctx, &cap.host, cap.node)? {
        targets.activate(cap, ctx)?;
    }
    Ok(JsValue::undefined())
}

/// What a click does besides being heard, decided before listeners can move
/// the clicked element.
pub(crate) struct ActivationTargets {
    label: Option<ElCap>,
    link: Option<ElCap>,
    button: Option<ElCap>,
}

impl ActivationTargets {
    /// An event that does not bubble activates only the element it is sent to.
    pub(crate) fn of(cap: &ElCap, bubbles: bool) -> Self {
        let doc = cap.host.doc.borrow();
        let reaches = |node: &NodeId| bubbles || *node == cap.node;
        let element = |node| ElCap::new(cap.host.clone(), node);
        // content inside a button or summary is part of it, and a link without
        // an address is ordinary content
        let is_link = |node: NodeId| (doc.is_html_element(node, "a") || doc.is_html_element(node, "area"))
            && doc.has_attribute(node, "href");
        let button = std::iter::successors(Some(cap.node), |&node| doc.parent(node))
            .take_while(|&node| !is_link(node) && !["input", "label", "select", "textarea"].iter()
                .any(|name| doc.is_html_element(node, name)))
            .find(|&node| doc.is_html_element(node, "button") || doc.summary_details(node).is_some())
            .filter(reaches)
            .map(element);
        Self {
            label: doc.label_click_target(cap.node).filter(reaches).map(element),
            link: click_hyperlink_target(&doc, cap.node).filter(|&node| is_link(node) && reaches(&node)).map(element),
            button,
        }
    }

    pub(crate) fn activate(self, cap: &ElCap, ctx: &mut Context) -> JsResult2<()> {
        if let Some(label) = self.label {
            return forward_label_click(&label, ctx);
        }
        if let Some(link) = self.link {
            follow_clicked_hyperlink(&link.current());
            return Ok(());
        }
        let cap = &self.button.unwrap_or_else(|| cap.current()).current();
        if cap.host.doc.borrow().form_control_disabled(cap.node) {
            return Ok(());
        }
        let submit_form = {
            let doc = cap.host.doc.borrow();
            doc.is_submit_button(cap.node).then(|| doc.form_owner(cap.node)).flatten()
        };
        if let Some(form) = submit_form {
            let form = ElCap::new(cap.host.clone(), form);
            if !submission_canceled(&form, Some(cap.node), ctx)? {
                submit_form_default(&form, Some(cap.node), ctx)?;
            }
            return Ok(());
        }
        let form = {
            let doc = cap.host.doc.borrow();
            (doc.is_html_element(cap.node, "input") || doc.is_html_element(cap.node, "button"))
                .then(|| doc.get_attribute(cap.node, "type"))
                .flatten()
                .filter(|kind| kind.eq_ignore_ascii_case("reset"))
                .and_then(|_| doc.form_owner(cap.node))
        };
        if let Some(node) = form {
            output::reset_form(&ElCap::new(cap.host.clone(), node), ctx)?;
        } else {
            command::activate(cap, ctx)?;
            let mut doc = cap.host.doc.borrow_mut();
            if let Some(details) = doc.summary_details(cap.node) {
                doc.toggle_details(details);
                cap.host.mark_dirty();
            }
        }
        Ok(())
    }
}

pub(crate) fn forward_label_click(label: &ElCap, ctx: &mut Context) -> JsResult2<()> {
    let label = label.current();
    let control = label.host.doc.borrow().labeled_control(label.node);
    if let Some(node) = control {
        let cap = ElCap::new(label.host.clone(), node);
        el_click(&JsValue::undefined(), &[], &cap, ctx)?;
    }
    Ok(())
}

fn click_hyperlink_target(doc: &Document, node: NodeId) -> Option<NodeId> {
    for current in std::iter::successors(Some(node), |&node| doc.parent(node)) {
        if doc.element_namespace(current) != Some(&Namespace::Html) {
            continue;
        }
        match doc.element_name(current) {
            Some("a" | "area") => return Some(current),
            Some("button" | "input" | "label" | "select" | "summary" | "textarea") => return None,
            _ => {}
        }
    }
    None
}

fn follow_clicked_hyperlink(cap: &ElCap) {
    if !cap.host.has_browsing_context.get() {
        return;
    }
    let doc = cap.host.doc.borrow();
    if !doc.is_live_node(cap.node) || doc.content_attribute(cap.node, "href").is_none()
        || (!doc.is_html_element(cap.node, "a") && !doc.is_connected(cap.node))
    {
        return;
    }
    if let Some(activate) = cap.host.link_activation.borrow().as_ref() {
        activate(&doc, cap.node, cap.host.has_transient_activation(), cap.host.opaque_origin.get());
    }
}

fn el_get_toggle(_t: &JsValue, _args: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "toggle"))
}

fn el_set_toggle(_t: &JsValue, args: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    cap.host.set_element_handler(cap.node, "toggle", args.first().cloned().unwrap_or_else(JsValue::null));
    Ok(JsValue::undefined())
}

fn el_get_before_toggle(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "beforetoggle"))
}

fn el_set_before_toggle(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    cap.host.set_element_handler(cap.node, "beforetoggle", args.first().cloned().unwrap_or_else(JsValue::null));
    Ok(JsValue::undefined())
}

fn el_get_value(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    if doc.is_html_element(cap.node, "select") {
        let value = doc.select_options(cap.node).into_iter()
            .find(|option| option.selected).map_or_else(String::new, |option| option.value);
        return Ok(JsString::from(value).into());
    }
    if doc.is_input_type(cap.node, "file") {
        let value = doc.selected_files(cap.node).first()
            .map_or_else(String::new, |file| format!("C:\\fakepath\\{}", file.name));
        return Ok(JsString::from(value).into());
    }
    if let Some(value) = doc.numeric_input_value(cap.node) {
        return Ok(JsString::from(value.as_ref()).into());
    }
    if let Some(value) = donnatella_css::color_input_value(&doc, cap.node) {
        return Ok(JsString::from(value).into());
    }
    if let Some(value) = doc.text_control_value(cap.node) {
        return Ok(JsString::from(value).into());
    }
    let default = if doc.is_input_type(cap.node, "radio") || doc.is_input_type(cap.node, "checkbox") { "on" } else { "" };
    Ok(JsString::from(doc.get_attribute(cap.node, "value").unwrap_or(default)).into())
}

fn el_set_value(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let v = if args.first().is_some_and(JsValue::is_null)
        && cap.host.doc.borrow().is_html_element(cap.node, "input")
    {
        String::new()
    } else {
        arg_string(args, 0, ctx)?
    };
    let cap = cap.current();
    let mut doc = cap.host.doc.borrow_mut();
    let previous = doc.text_selection(cap.node);
    if doc.is_input_type(cap.node, "file") {
        if !v.is_empty() {
            let error = JsNativeError::error()
                .with_message("File input values can only be set to the empty string").into_opaque(ctx);
            error.set(js_string!("name"), js_string!("InvalidStateError"), true, ctx)?;
            return Err(JsError::from_opaque(JsValue::from(error)));
        }
        doc.clear_selected_files(cap.node);
    } else if doc.is_html_element(cap.node, "select") {
        doc.set_select_value(cap.node, &v);
    } else if doc.is_input_type(cap.node, "color") {
        let value = donnatella_css::sanitize_color_input_value(&doc, cap.node, &v);
        doc.set_color_input_value(cap.node, &value);
    } else if !doc.set_numeric_input_value(cap.node, &v) && !doc.set_text_control_value(cap.node, &v) {
        doc.set_attribute(cap.node, "value", &v);
    }
    drop(doc);
    cap.host.mark_dirty();
    text_selection::queue_if_changed(&cap, previous, false, ctx);
    Ok(JsValue::undefined())
}

fn el_get_checked(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(doc.input_checked(cap.node).into())
}

fn el_set_checked(_t: &JsValue, args: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let v = args.get(0).map(|x| x.to_boolean()).unwrap_or(false);
    cap.host.doc.borrow_mut().set_input_checked(cap.node, v);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_get_default_checked(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().content_attribute(cap.node, "checked").is_some().into())
}

fn el_set_default_checked(_t: &JsValue, args: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let mut doc = cap.host.doc.borrow_mut();
    if args.first().is_some_and(JsValue::to_boolean) {
        doc.set_attribute(cap.node, "checked", "");
    } else {
        doc.remove_attribute(cap.node, "checked");
    }
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_get_indeterminate(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().input_indeterminate(cap.node).into())
}

fn el_set_indeterminate(_t: &JsValue, args: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    cap.host.doc.borrow_mut().set_input_indeterminate(cap.node, args.first().is_some_and(JsValue::to_boolean));
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_get_disabled(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(doc.has_attribute(cap.node, "disabled")))
}

fn el_set_disabled(_t: &JsValue, args: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let v = args.get(0).map(|x| x.to_boolean()).unwrap_or(false);
    let mut doc = cap.host.doc.borrow_mut();
    if v {
        doc.set_attribute(cap.node, "disabled", "disabled");
    } else {
        doc.remove_attribute(cap.node, "disabled");
    }
    drop(doc);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_get_href(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(
        doc.get_attribute(cap.node, "href").unwrap_or(""),
    )))
}

fn el_get_src(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(
        doc.get_attribute(cap.node, "src").unwrap_or(""),
    )))
}

fn el_get_datalist(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let list = cap.host.doc.borrow().input_datalist(cap.node);
    match list {
        Some(node) => node_to_js(&cap.host, node, ctx),
        None => Ok(JsValue::null()),
    }
}

fn el_get_labeled_control(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let control = cap.host.doc.borrow().labeled_control(cap.node);
    control.map_or_else(|| Ok(JsValue::null()), |node| node_to_js(&cap.host, node, ctx))
}

fn el_get_label_form(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let form = {
        let doc = cap.host.doc.borrow();
        doc.labeled_control(cap.node).and_then(|node| doc.form_owner(node))
    };
    form.map_or_else(|| Ok(JsValue::null()), |node| node_to_js(&cap.host, node, ctx))
}

fn el_get_legend_form(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let form = {
        let doc = cap.host.doc.borrow();
        doc.parent(cap.node).filter(|&node| doc.is_html_element(node, "fieldset")).and_then(|node| doc.form_owner(node))
    };
    form.map_or_else(|| Ok(JsValue::null()), |node| node_to_js(&cap.host, node, ctx))
}

fn el_get_fieldset_type(_: &JsValue, _: &[JsValue], _: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(js_string!("fieldset").into())
}

fn el_get_required(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().has_attribute(cap.node, "required").into())
}

fn el_get_multiple(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().has_attribute(cap.node, "multiple").into())
}

fn el_set_multiple(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    reflect_validation_flag(cap, args, "multiple")
}

fn el_get_read_only(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.doc.borrow().has_attribute(cap.node, "readonly").into())
}

fn el_set_required(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    reflect_validation_flag(cap, args, "required")
}

fn el_set_read_only(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    reflect_validation_flag(cap, args, "readonly")
}

fn reflect_validation_flag(cap: &ElCap, args: &[JsValue], attribute: &str) -> JsResult2<JsValue> {
    let mut doc = cap.host.doc.borrow_mut();
    if args.first().is_some_and(JsValue::to_boolean) {
        doc.set_attribute(cap.node, attribute, "");
    } else {
        doc.remove_attribute(cap.node, attribute);
    }
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn base_uri(doc: &Document) -> String {
    let fallback = doc.inherited_base_url.as_deref().or(doc.url.as_deref()).unwrap_or("about:blank");
    let parsed = donnatella_net::Url::parse(fallback).ok();
    // the engine's own URLs are for what it can fetch; `<base>` may still set
    // one such as `mailto:x` or `sc://host/path`, which scripts resolve against
    let other = doc.first_base_href()
        .and_then(|(_, href)| url::Url::parse(href).ok())
        .filter(|url| doc.policy.allows("base-uri", url.as_str()))
        .filter(|url| !matches!(url.scheme(), "data" | "javascript" | "http" | "https" | "file" | "ftp" | "ws" | "wss"));
    if let Some(url) = other {
        return url.to_string();
    }
    donnatella_render::resolve_document_base(doc, parsed.as_ref())
        .map_or_else(|| fallback.to_owned(), |url| url.to_string())
}

fn el_get_base_uri(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    if node_owner_document_depth(&cap.host, cap.node) != 0 {
        return Ok(js_string!("about:blank").into());
    }
    Ok(JsString::from(base_uri(&cap.host.doc.borrow())).into())
}

fn doc_get_base_uri(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(js_string!("about:blank").into());
    }
    Ok(JsString::from(base_uri(&cap.host.doc.borrow())).into())
}

pub(crate) fn reflect_url(host: &Rc<DomHost>, doc: &Document, node: NodeId, attribute: &str) -> JsResult2<JsValue> {
    let inert = node_owner_document_depth(host, node) != 0;
    let is_base = attribute == "href" && doc.is_html_element(node, "base");
    let value = match doc.content_attribute(node, attribute) {
        Some(value) => value,
        None if is_base => "",
        None => return Ok(js_string!("").into()),
    };
    if inert {
        let url = donnatella_net::Url::parse(value)
            .map(|url| url.to_string())
            .unwrap_or_else(|_| value.to_owned());
        return Ok(JsString::from(url).into());
    }
    let fallback = doc.inherited_base_url.as_deref().or(doc.url.as_deref()).unwrap_or("about:blank");
    let fallback_url = donnatella_net::Url::parse(fallback).ok();
    let base = if is_base {
        fallback_url
    } else {
        donnatella_render::resolve_document_base(doc, fallback_url.as_ref())
    };
    let legacy_encoding = match attribute {
        "href" => is_base || doc.is_html_element(node, "link"),
        "data" => doc.is_html_element(node, "object"),
        "src" => doc.is_frame_element(node)
            || ["audio", "embed", "img", "input", "script", "source", "track", "video"]
                .into_iter().any(|tag| doc.is_html_element(node, tag)),
        "poster" => doc.is_html_element(node, "video"),
        "action" => doc.is_html_element(node, "form"),
        "formaction" => doc.is_html_element(node, "input") || doc.is_html_element(node, "button"),
        _ => false,
    };
    let parsed = if legacy_encoding {
        donnatella_net::Url::parse_with_base_and_encoding(value, base.as_ref(), doc.character_encoding)
    } else {
        donnatella_net::Url::parse_with_base(value, base.as_ref())
    };
    let url = parsed.map(|url| url.to_string())
        .unwrap_or_else(|_| {
            if is_base && value.is_empty() && fallback == "about:blank" {
                fallback.to_owned()
            } else {
                value.to_owned()
            }
        });
    Ok(JsString::from(url).into())
}

fn el_set_attr_string(
    attr: &str,
    args: &[JsValue],
    cap: &ElCap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let cap = &cap.current();
    let v = trusted_attribute_value(cap, attr, args.get_or_undefined(0), ctx)?;
    let cap = &after_conversion(cap)?;
    cap.host.doc.borrow_mut().set_attribute(cap.node, attr, &v);
    invalidate_image_request(cap, attr);
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_set_href(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_set_attr_string("href", args, cap, ctx)
}

fn el_set_src(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_set_attr_string("src", args, cap, ctx)
}

fn el_get_attr(_t: &JsValue, _a: &[JsValue], cap: &ElCap, attr: &str) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(
        doc.get_attribute(cap.node, attr).unwrap_or(""),
    )))
}

fn el_form_submit(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    submit_form_default(cap, None, ctx)?;
    Ok(JsValue::undefined())
}

fn el_form_request_submit(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let submitter = if let Some(argument) = args.first().filter(|value| !value.is_null_or_undefined()) {
        let button = element_cap(argument, ctx)
            .ok_or_else(|| JsNativeError::typ().with_message("requestSubmit requires a submit button"))?;
        let document = button.host.doc.borrow();
        if !document.is_submit_button(button.node) {
            return Err(JsNativeError::typ().with_message("requestSubmit requires a submit button").into());
        }
        if !Rc::ptr_eq(&button.host, &cap.host) || document.form_owner(button.node) != Some(cap.node) {
                        return Err(crate::dom_exception::new_error("NotFoundError", "The submitter is not owned by this form", ctx));
        }
        Some(button.node)
    } else {
        None
    };
    if !submission_canceled(cap, submitter, ctx)? {
        submit_form_default(cap, submitter, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn can_submit_form(cap: &ElCap) -> bool {
    cap.host.has_browsing_context.get() && cap.host.forms_allowed.get()
        && cap.host.doc.borrow().policy.forms_allowed()
        && cap.host.doc.borrow().is_connected(cap.node)
}

pub(crate) fn submission_canceled(cap: &ElCap, submitter: Option<NodeId>, ctx: &mut Context) -> JsResult2<bool> {
    if cap.identity.constructing_entry_list.get()
        || !can_submit_form(cap)
        || !cap.host.firing_submission_events.borrow_mut().insert(cap.node)
    {
        return Ok(true);
    }
    let result = (|| {
        let skip = cap.host.doc.borrow().form_submission_skips_validation(cap.node, submitter);
        if !skip && !validation::validate_form(cap, ctx, true)? {
            return Ok(true);
        }
        submit_event::fire(cap, submitter, ctx).map(|allowed| !allowed)
    })();
    cap.host.firing_submission_events.borrow_mut().remove(&cap.node);
    result
}

fn submit_form_default(cap: &ElCap, submitter: Option<NodeId>, ctx: &mut Context) -> JsResult2<()> {
    if !can_submit_form(cap) {
        return Ok(());
    }
    let entry_submitter = submitter.map(|node| {
        crate::form_entries::Submitter::from_document(&cap.host.doc.borrow(), node)
    });
    // The formdata listener can change the submission method or detach the form.
    let Some(entries) = crate::form_data::submission_entries(cap, entry_submitter, ctx)? else {
        return Ok(());
    };
    let doc = cap.host.doc.borrow();
    let button = submitter.filter(|&node| doc.is_submit_button(node));
    let method = button.and_then(|node| doc.get_attribute(node, "formmethod"))
        .or_else(|| doc.get_attribute(cap.node, "method"));
    if method.is_some_and(|method| method.eq_ignore_ascii_case("dialog")) {
        let dialog = std::iter::successors(doc.parent(cap.node), |&node| doc.parent(node))
            .find(|&node| doc.is_html_element(node, "dialog"));
        let value = button.and_then(|node| {
            if doc.is_input_type(node, "image") {
                let (x, y) = doc.image_submit_point(node);
                Some(format!("{x},{y}"))
            } else {
                doc.get_attribute(node, "value").map(str::to_owned)
            }
        });
        drop(doc);
        if let Some(node) = dialog {
            close_dialog(&ElCap::new(cap.host.clone(), node), value, ctx)?;
        }
    } else if let Some(submit) = cap.host.form_submitter.borrow().clone() {
        submit(&doc, cap.node, entry_submitter, entries);
    }
    Ok(())
}

fn install_dialog_prototype(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let interface = metadata::Interface::Dialog;
    for (name, method) in [
        ("show", el_dialog_show as ElementGetter),
        ("showModal", el_dialog_show_modal),
        ("close", el_dialog_close),
        ("requestClose", el_dialog_request_close),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), metadata::bound_method(interface, method))
            .name(js_string!(name))
            .build();
        prototype.define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder()
                .value(function)
                .writable(true)
                .enumerable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
    }
    metadata::install_accessors(prototype, interface, &[
        ("returnValue", el_get_dialog_return, Some(el_set_dialog_return)),
        ("closedBy", el_get_dialog_closed_by, Some(el_set_dialog_closed_by)),
    ], ctx)
}

fn show_dialog(cap: &ElCap, modal: bool, source: Option<&ElCap>, ctx: &mut Context) -> JsResult2<JsValue> {
    let can_show = cap.host.doc.borrow().can_show_dialog(cap.node, modal)
        .map_err(|message| crate::dom_exception::new_error("InvalidStateError", message, ctx))?;
    if !can_show {
        return Ok(JsValue::undefined());
    }
    if modal && !cap.host.has_browsing_context.get() {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError", "A modal dialog requires an active document.", ctx,
        ));
    }
    if !crate::toggle_event::fire(&cap.host, cap.node, "beforetoggle", (false, true, true), source, ctx)? {
        return Ok(JsValue::undefined());
    }
    let cap = cap.capture().resolved();
    {
        let mut doc = cap.host.doc.borrow_mut();
        if doc.has_attribute(cap.node, "open")
            || modal && (!doc.is_connected(cap.node) || !cap.host.has_browsing_context.get()
                || doc.is_popover_open(cap.node))
        {
            return Ok(JsValue::undefined());
        }
        doc.show_dialog(cap.node, modal)
            .map_err(|message| crate::dom_exception::new_error("InvalidStateError", message, ctx))?;
    }
    cap.host.mark_dirty();
    *cap.identity.toggle_source.borrow_mut() = source.map(ElCap::capture);
    crate::focus::remember_dialog_focus(&cap.host, cap.node);
    let boundary = cap.host.doc.borrow().dialog_popover_ancestor(cap.node);
    popover::dismiss(&cap.host, boundary, ctx)?;
    let cap = cap.current();
    crate::focus::dialog_opened(&cap.host, cap.node, ctx)?;
    Ok(JsValue::undefined())
}

fn el_dialog_show(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    show_dialog(cap, false, None, ctx)
}

fn el_dialog_show_modal(_: &JsValue, _: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    show_dialog(cap, true, None, ctx)
}

fn el_dialog_close(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let result = dialog_result(args, ctx)?;
    close_dialog(&cap.current(), result, ctx)?;
    Ok(JsValue::undefined())
}

fn el_dialog_request_close(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let result = dialog_result(args, ctx)?;
    let cap = cap.current();
    request_dialog_close(&cap.host, cap.node, result, ctx)?;
    Ok(JsValue::undefined())
}

fn dialog_result(args: &[JsValue], ctx: &mut Context) -> JsResult2<Option<String>> {
    args.first().filter(|arg| !arg.is_undefined())
        .map(|arg| arg.to_string(ctx).map(|value| value.to_std_string_escaped()))
        .transpose()
}

pub(crate) fn request_dialog_close(
    host: &Rc<DomHost>, node: NodeId, result: Option<String>, ctx: &mut Context,
) -> JsResult2<bool> {
    request_dialog_close_from(host, node, result, None, ctx)
}

fn request_dialog_close_from(
    host: &Rc<DomHost>, node: NodeId, result: Option<String>, source: Option<&ElCap>, ctx: &mut Context,
) -> JsResult2<bool> {
    if !host.has_browsing_context.get() {
        return Ok(false);
    }
    {
        let doc = host.doc.borrow();
        if !doc.is_html_element(node, "dialog") || !doc.has_attribute(node, "open")
            || !doc.is_connected(node)
        {
            return Ok(false);
        }
    }
    if !host.requesting_dialog_close.borrow_mut().insert(node) {
        return Ok(false);
    }
    let canceled = crate::events::dispatch(ctx, host, node, crate::UiEvent {
        kind: "cancel", bubbles: false, cancelable: true,
    }, crate::events::EventDetail::None);
    host.requesting_dialog_close.borrow_mut().remove(&node);
    if canceled? || !host.doc.borrow().is_connected(node) {
        return Ok(false);
    }
    close_dialog_from(&ElCap::new(host.clone(), node), result, source, ctx)
}

pub(crate) fn close_dialog(cap: &ElCap, result: Option<String>, ctx: &mut Context) -> JsResult2<bool> {
    close_dialog_from(cap, result, None, ctx)
}

fn close_dialog_from(
    cap: &ElCap, result: Option<String>, source: Option<&ElCap>, ctx: &mut Context,
) -> JsResult2<bool> {
    if !cap.host.doc.borrow().has_attribute(cap.node, "open") {
        return Ok(false);
    }
    crate::toggle_event::fire(&cap.host, cap.node, "beforetoggle", (true, false, false), source, ctx)?;
    let cap = cap.capture().resolved();
    let was_modal = cap.host.doc.borrow().is_modal_dialog(cap.node);
    if !cap.host.doc.borrow_mut().close_dialog(cap.node, result) {
        return Ok(false);
    }
    cap.host.mark_dirty();
    *cap.identity.toggle_source.borrow_mut() = source.map(ElCap::capture);
    crate::focus::dialog_closed(&cap.host, cap.node, was_modal, ctx)?;
    let callback = NativeFunction::from_copy_closure_with_captures(
        |_, _, cap: &ElementCapture, ctx| {
            let cap = cap.resolved();
            crate::events::dispatch(ctx, &cap.host, cap.node, crate::UiEvent {
                kind: "close", bubbles: false, cancelable: false,
            }, crate::events::EventDetail::None)?;
            Ok(JsValue::undefined())
        },
        cap.capture(),
    );
    cap.host.schedule_timer(0, nf(callback, ctx));
    Ok(true)
}

fn el_get_dialog_closed_by(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(JsString::from(cap.host.doc.borrow().dialog_close_mode(cap.node).keyword())))
}

fn el_set_dialog_closed_by(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_set_attr_string("closedby", args, cap, ctx)
}

fn el_get_dialog_return(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(doc.dialog_return_value(cap.node))))
}

fn el_set_dialog_return(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let value = arg_string(args, 0, ctx)?;
    let cap = cap.current();
    cap.host.doc.borrow_mut().set_dialog_return_value(cap.node, value);
    Ok(JsValue::undefined())
}

fn el_get_dialog_close(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "close"))
}

fn el_set_dialog_close(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    cap.host.set_element_handler(cap.node, "close", args.first().cloned().unwrap_or_else(JsValue::null));
    Ok(JsValue::undefined())
}

fn el_get_dialog_cancel(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "cancel"))
}

fn el_set_dialog_cancel(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    cap.host.set_element_handler(cap.node, "cancel", args.first().cloned().unwrap_or_else(JsValue::null));
    Ok(JsValue::undefined())
}

fn install_image_prototype(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    let interface = metadata::Interface::Image;
    metadata::install_accessors(
        prototype,
        interface,
        &[
            ("width", el_get_image_width, Some(el_set_image_width)),
            ("height", el_get_image_height, Some(el_set_image_height)),
            ("complete", el_get_complete, None),
            ("currentSrc", el_get_current_src, None),
            ("naturalWidth", el_get_natural_width, None),
            ("naturalHeight", el_get_natural_height, None),
            ("onload", el_get_resource_load, Some(el_set_resource_load)),
            ("onerror", el_get_resource_error, Some(el_set_resource_error)),
        ],
        ctx,
    )?;
    let method = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |this, args, ctx| match metadata::receiver(this, metadata::Interface::Image, ctx) {
            Ok((host, node)) => crate::image_loading::decode(this, args, &ElCap::new(host, node), ctx),
            Err(error) => Ok(boa_engine::object::builtins::JsPromise::reject(error, ctx)?.into()),
        },
    )).name(js_string!("decode")).build();
    prototype.define_property_or_throw(
        js_string!("decode"),
        PropertyDescriptor::builder().value(method)
            .writable(true).enumerable(true).configurable(true).build(),
        ctx,
    )?;
    Ok(())
}

fn install_embedded_resource_handlers(
    prototype: &JsObject, interface: metadata::Interface, ctx: &mut Context,
) -> JsResult2<()> {
    metadata::install_accessors(
        prototype,
        interface,
        &[
            ("onload", |_, _, cap, ctx| Ok(resource_handler(cap, "load", ctx)), Some(el_set_resource_load)),
            ("onerror", |_, _, cap, ctx| Ok(resource_handler(cap, "error", ctx)), Some(el_set_resource_error)),
        ],
        ctx,
    )
}

fn invalidate_image_request(cap: &ElCap, attr: &str) {
    if !["src", "srcset", "sizes", "media", "type", "crossorigin", "referrerpolicy"].iter().any(|name| attr.eq_ignore_ascii_case(name)) {
        return;
    }
    let doc = cap.host.doc.borrow();
    if doc.is_html_element(cap.node, "img") || doc.is_html_element(cap.node, "input") {
        crate::image_loading::invalidate_decodes(&cap.host, &doc, cap.node);
        cap.host.image_requests.borrow_mut().remove(&cap.node);
    } else if doc.is_html_element(cap.node, "source") {
        crate::image_loading::invalidate_decodes(&cap.host, &doc, cap.node);
        if let Some(picture) = doc.parent(cap.node).filter(|&parent| doc.is_html_element(parent, "picture")) {
            let mut requests = cap.host.image_requests.borrow_mut();
            for child in doc.children(picture) {
                requests.remove(child);
            }
        }
    }
}

fn el_get_complete(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let no_source = ["src", "srcset"].iter().all(|name| doc.content_attribute(cap.node, name).is_none_or(str::is_empty))
        && !doc.parent(cap.node).is_some_and(|node| doc.is_html_element(node, "picture"));
    Ok((no_source || cap.host.image_requests.borrow().contains_key(&cap.node)).into())
}

fn image_dimension(cap: &ElCap, attr: &str) -> u32 {
    let doc = cap.host.doc.borrow();
    if doc.is_html_element(cap.node, "input") && !doc.is_input_type(cap.node, "image") {
        return 0;
    }
    let raw = doc.content_attribute(cap.node, attr).map(str::to_owned);
    drop(doc);

    let width = attr == "width";
    if let Some(rect) = cap.host.element_box(cap.node) {
        return (if width { rect.content_width() } else { rect.content_height() }) as u32;
    }
    let from_attr = raw.as_deref().and_then(|value| {
        let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
        if let Some(magnitude) = value.strip_prefix('-') {
            return metadata::parse_unsigned_large(magnitude)
                .filter(|&number| number == 0 && magnitude.starts_with('0'));
        }
        metadata::parse_unsigned_large(value)
    });
    if let Some(value) = from_attr.and_then(|value| u32::try_from(value).ok()) {
        return value;
    }
    let (natural_width, natural_height) = natural_image_size(cap);
    if width { natural_width } else { natural_height }
}

fn el_get_image_width(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(image_dimension(cap, "width").into())
}

fn el_get_image_height(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(image_dimension(cap, "height").into())
}

fn set_image_dimension(cap: &ElCap, attr: &str, value: &JsValue, ctx: &mut Context) -> JsResult2<JsValue> {
    let dimension = value.to_u32(ctx)?;
    let cap = cap.current();
    cap.host.doc.borrow_mut().set_attribute_ns(cap.node, donnatella_dom::Attribute {
        name: attr.to_owned(), value: dimension.to_string(), namespace: None, prefix: None,
    });
    cap.host.mark_dirty();
    Ok(JsValue::undefined())
}

fn el_set_image_width(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    set_image_dimension(cap, "width", args.first().unwrap_or(&JsValue::undefined()), ctx)
}

fn el_set_image_height(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    set_image_dimension(cap, "height", args.first().unwrap_or(&JsValue::undefined()), ctx)
}

fn el_get_current_src(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    let requests = cap.host.image_requests.borrow();
    let src = requests.get(&cap.node).map_or("", |request| request.url.as_str());
    Ok(JsValue::from(JsString::from(src)))
}

fn natural_image_size(cap: &ElCap) -> (u32, u32) {
    cap.host.image_requests.borrow().get(&cap.node)
        .and_then(|request| request.natural_size).unwrap_or_default()
}

fn el_get_natural_width(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(natural_image_size(cap).0))
}

fn el_get_natural_height(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(natural_image_size(cap).1))
}

fn set_formdata_handler(cap: &ElCap, args: &[JsValue]) -> JsResult2<JsValue> {
    cap.host.set_element_handler(cap.node, "formdata", args.first().cloned().unwrap_or_else(JsValue::null));
    Ok(JsValue::undefined())
}

fn el_get_resource_load(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "load"))
}

fn resource_handler(cap: &ElCap, kind: &str, ctx: &mut Context) -> JsValue {
    cap.host.element_handler_override(cap.node, kind)
        .unwrap_or_else(|| crate::events::attribute_handler(ctx, &cap.host, cap.node, kind))
}

fn el_set_resource_load(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    cap.host.set_element_handler(cap.node, "load", args.first().cloned().unwrap_or_else(JsValue::null));
    Ok(JsValue::undefined())
}

fn el_get_resource_error(_: &JsValue, _: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(cap.host.element_handler(cap.node, "error"))
}

fn el_set_resource_error(_: &JsValue, args: &[JsValue], cap: &ElCap, _: &mut Context) -> JsResult2<JsValue> {
    cap.host.set_element_handler(cap.node, "error", args.first().cloned().unwrap_or_else(JsValue::null));
    Ok(JsValue::undefined())
}

fn el_get_name(_t: &JsValue, a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let _ = a;
    el_get_attr(_t, a, cap, "name")
}

fn el_get_type(_t: &JsValue, a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let _ = a;
    el_get_attr(_t, a, cap, "type")
}

fn el_set_name(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_set_attr_string("name", args, cap, ctx)
}

fn el_set_type(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_set_attr_string("type", args, cap, ctx)
}

/// `el.classList`, backed by the `class` attribute.
fn el_get_class_list(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(token_list::cached(cap, token_list::CLASS, ctx)?.into())
}

/// `el.classList = "a b"` assigns the list's value.
fn el_set_class_list(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let list = token_list::cached(cap, token_list::CLASS, ctx)?;
    token_list::forward_value(&list, args, ctx)
}

// ---- document / window ------------------------------------------------------

/// Build a `document`-like JS object for `host` (used for the main document
/// and for `document.implementation.createHTMLDocument`).
pub fn document_object(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult2<JsObject> {
    document_object_at_depth(host, 0, ctx)
}

fn document_object_at_depth(host: &Rc<DomHost>, template_depth: u32, ctx: &mut Context) -> JsResult2<JsObject> {
    if template_depth == 0 {
        if let Some(document) = host.document_obj.borrow().clone() {
            return Ok(document);
        }
    } else if let Some((_, document)) = host.template_document_objs.borrow().iter().find(|(depth, _)| *depth == template_depth) {
        return Ok(document.clone());
    }
    let document_node = if template_depth == 0 {
        DOCUMENT_NODE
    } else if let Some(node) = host.template_document_node.get() {
        node
    } else {
        let node = host.doc.borrow_mut().create_document_node();
        host.template_document_node.set(Some(node));
        set_node_owner_document_depth(host, node, template_depth);
        node
    };
    let cap = Cap { host: host.clone(), template_depth, document_node };
    let prototype = parser::document_prototype(ctx);
    let document = JsObject::from_proto_and_data(prototype, DocumentData {
        cap: cap.clone(),
        realm: ctx.realm().clone(),
        global: (template_depth == 0 && host.has_browsing_context.get()).then(|| ctx.global_object()),
        sheets: Default::default(),
    });
    install_parent_node_methods(&document, ctx)?;
    install_is_connected(&document, ctx)?;
    let root = ElCap::new(host.clone(), document_node);
    for (name, get) in [
        ("childNodes", el_get_child_nodes as ElementGetter),
        ("firstChild", el_get_first_child),
        ("lastChild", el_get_last_child),
        ("childElementCount", el_get_child_element_count),
    ] {
        let get = nf(element_native(get, &root), ctx);
        define_accessor(&document, name, get, None, ctx)?;
    }

    let get = nf(element_native(|_, _, cap, _| Ok(cap.host.element_handler(cap.node, "formdata")), &root), ctx);
    let set = nf(element_native(|_, args, cap, _| set_formdata_handler(cap, args), &root), ctx);
    define_accessor(&document, "onformdata", get, Some(set), ctx)?;
    let get = nf(element_native(|_, _, cap, _| Ok(cap.host.element_handler(cap.node, "readystatechange")), &root), ctx);
    let set = nf(element_native(|_, args, cap, _| {
        cap.host.set_element_handler(cap.node, "readystatechange", args.first().cloned().unwrap_or_else(JsValue::null));
        Ok(JsValue::undefined())
    }, &root), ctx);
    define_accessor(&document, "onreadystatechange", get, Some(set), ctx)?;
    for &event in ["click", "select", "selectionchange", "visibilitychange"].iter().chain(crate::events::HANDLER_EVENTS) {
        let get = nf(NativeFunction::from_copy_closure_with_captures(
            move |_, _, cap: &ElCap, _| Ok(cap.host.element_handler(cap.node, event)), root.clone(),
        ), ctx);
        let set = nf(NativeFunction::from_copy_closure_with_captures(
            move |_, args, cap: &ElCap, _| {
                cap.host.set_element_handler(cap.node, event, args.first().cloned().unwrap_or_else(JsValue::null));
                Ok(JsValue::undefined())
            }, root.clone(),
        ), ctx);
        define_accessor(&document, format!("on{event}").leak(), get, Some(set), ctx)?;
    }

    {
        let document = &document;
        let cap = &cap;
        let mut add = |name: &str,
                       f: fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>| {
            document.create_data_property_or_throw(
                js_string!(name),
                nf(NativeFunction::from_copy_closure_with_captures(
                    move |this, args, cap: &Cap, ctx| {
                        let result = f(this, args, cap, ctx);
                        finish_dom_operation(&cap.host, ctx);
                        result
                    },
                    cap.clone(),
                ), ctx),
                ctx,
            )
        };
        add("getElementById", doc_get_element_by_id)?;
        add("getElementsByTagName", doc_get_elements_by_tag_name)?;
        add("getElementsByTagNameNS", doc_get_elements_by_tag_name_ns)?;
        add("getElementsByClassName", doc_get_elements_by_class_name)?;
        add("getElementsByName", doc_get_elements_by_name)?;
        add("createElement", doc_create_element)?;
        add("createElementNS", doc_create_element_ns)?;
        add("elementFromPoint", geometry::element_from_point)?;
        add("elementsFromPoint", geometry::elements_from_point)?;
        add("importNode", doc_import_node)?;
        add("adoptNode", doc_adopt_node)?;
        add("createTextNode", doc_create_text_node)?;
        add("createComment", doc_create_comment)?;
        add("createProcessingInstruction", doc_create_processing_instruction)?;
        add("createCDATASection", doc_create_cdata)?;
        add("createDocumentFragment", doc_create_document_fragment)?;
        add("appendChild", doc_append_child)?;
        add("insertBefore", doc_insert_before)?;
        add("removeChild", doc_remove_child)?;
        add("querySelector", doc_query_selector)?;
        add("querySelectorAll", doc_query_selector_all)?;
        add("open", doc_open)?;
        add("close", doc_close)?;
        add("write", doc_write)?;
        add("writeln", doc_writeln)?;
        add("addEventListener", doc_add_event_listener)?;
        add("removeEventListener", doc_remove_event_listener)?;
        add("dispatchEvent", doc_dispatch_event)?;
        add("createEvent", doc_create_event)?;
        add("hasFocus", doc_has_focus)?;

        let mut accessor = |name: &str,
                            get: fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>,
                            set: Option<
            fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>,
        >| {
            let mut b = PropertyDescriptor::builder()
                .get(nf(
                    NativeFunction::from_copy_closure_with_captures(get, cap.clone()),
                    ctx,
                ))
                .enumerable(true)
                .configurable(true);
            if let Some(s) = set {
                b = b.set(nf(
                    NativeFunction::from_copy_closure_with_captures(s, cap.clone()),
                    ctx,
                ));
            }
            document.define_property_or_throw(js_string!(name), b.build(), ctx)
        };
        accessor("body", doc_get_body, Some(doc_set_body))?;
        accessor("head", doc_get_head, None)?;
        accessor("documentElement", doc_get_document_element, None)?;
        accessor("scrollingElement", geometry::document_scrolling_element, None)?;
        accessor("rootElement", doc_get_svg_root, None)?;
        accessor("doctype", doc_get_doctype, None)?;
        accessor("activeElement", doc_get_active_element, None)?;
        accessor("title", doc_get_title, Some(doc_set_title))?;
        accessor("URL", doc_get_url, None)?;
        accessor("documentURI", doc_get_url, None)?;
        accessor("contentType", doc_get_content_type, None)?;
        accessor("compatMode", doc_get_compat_mode, None)?;
        accessor("baseURI", doc_get_base_uri, None)?;
        accessor("nodeType", doc_get_node_type, None)?;
        accessor("nodeName", doc_get_node_name, None)?;
        accessor("readyState", doc_get_ready_state, None)?;
        accessor("cookie", doc_get_cookie, Some(doc_set_cookie))?;
        accessor("domain", doc_get_domain, None)?;
        accessor("referrer", doc_get_referrer, None)?;
        accessor("characterSet", doc_get_charset, None)?;
        accessor("charset", doc_get_charset, None)?;
        accessor("inputEncoding", doc_get_charset, None)?;
        accessor("defaultView", doc_get_default_view, None)?;
        accessor("location", doc_get_location, None)?;
        accessor("currentScript", doc_get_current_script, None)?;
        accessor("forms", doc_get_forms, None)?;

        let implementation = JsObject::with_null_proto();
        for (name, method) in [
            ("createHTMLDocument", impl_create_html_document as DocumentMethod),
            ("createDocument", impl_create_document),
            ("createDocumentType", impl_create_document_type),
            // every feature is claimed, as the DOM standard requires
            ("hasFeature", |_, _, _, _| Ok(true.into())),
        ] {
            implementation.create_data_property_or_throw(
                js_string!(name),
                nf(NativeFunction::from_copy_closure_with_captures(method, cap.clone()), ctx),
                ctx,
            )?;
        }
        document.create_data_property_or_throw(
            js_string!("implementation"),
            JsValue::from(implementation),
            ctx,
        )?;
    }

    if template_depth == 0 {
        *host.document_obj.borrow_mut() = Some(document.clone());
    } else {
        host.template_document_objs.borrow_mut().push((template_depth, document.clone()));
    }
    Ok(document)
}

type DocumentMethod = fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>;

fn impl_create_document_type(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let [name, public, system, ..] = args else {
        return Err(JsNativeError::typ().with_message("createDocumentType requires three arguments").into());
    };
    let name = name.to_string(ctx)?.to_std_string_escaped();
    let public = public.to_string(ctx)?.to_std_string_escaped();
    let system = system.to_string(ctx)?.to_std_string_escaped();
    if name.chars().any(|ch| matches!(ch, '\0' | '>' | ' ' | '\t' | '\n' | '\r' | '\x0c')) {
        return Err(crate::dom_exception::new_error("InvalidCharacterError", "Invalid doctype name", ctx));
    }
    let node = cap.host.doc.borrow_mut().create_doctype(
        &name, (!public.is_empty()).then_some(public), (!system.is_empty()).then_some(system), false,
    );
    node_to_js(&cap.host, node, ctx)
}

fn impl_create_document(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let [namespace, name, ..] = args else {
        return Err(JsNativeError::typ().with_message("createDocument requires two arguments").into());
    };
    let namespace = nullable_namespace(namespace, ctx)?;
    let name = nullable_namespace(name, ctx)?;
    let doctype = if let Some(value) = args.get(2).filter(|value| !value.is_null_or_undefined()) {
        Some(node_location(value, ctx).filter(|node| {
            matches!(node.host.doc.borrow().kind(node.node), NodeKind::Doctype { .. })
        }).ok_or_else(|| JsNativeError::typ().with_message("Expected a DocumentType or null"))?)
    } else {
        None
    };
    let mime = match namespace.as_str() {
        "http://www.w3.org/1999/xhtml" => "application/xhtml+xml",
        "http://www.w3.org/2000/svg" => "image/svg+xml",
        _ => "application/xml",
    };
    let mut doc = Document::new();
    doc.is_xml = true;
    doc.scripting_enabled = false;
    doc.content_type = Some(mime);
    let root = if name.is_empty() { None } else {
        let (local, namespace, prefix) = parse_namespace_name(namespace, &name, ctx)?;
        Some(doc.create_element_with_prefix(local, namespace, prefix))
    };
    let host = DomHost::new(doc);
    if let Some(doctype) = doctype {
        let node = adopt_subtree(&host, doctype, ctx)?;
        host.doc.borrow_mut().append_child(DOCUMENT_NODE, node);
    }
    if let Some(root) = root {
        host.doc.borrow_mut().append_child(DOCUMENT_NODE, root);
    }
    cap.host.register_detached_document(&host);
    let obj = document_object(&host, ctx)?;
    let prototype = parser::xml_document_prototype(ctx);
    obj.set_prototype(prototype);
    Ok(obj.into())
}

fn impl_create_html_document(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    // A throwaway document for support detection / parsing; not attached to
    // the page's host, so mutations don't leak into the rendered DOM.
    let title = args.first().filter(|value| !value.is_undefined())
        .map(|value| value.to_string(ctx).map(|text| text.to_std_string_escaped())).transpose()?;
    let host = DomHost::new({
        let mut d = Document::new();
        d.url = Some("about:blank".to_owned());
        let doctype = d.create_doctype("html", None, None, false);
        d.append_child(DOCUMENT_NODE, doctype);
        let html = d.create_element("html", Namespace::Html);
        d.append_child(DOCUMENT_NODE, html);
        let head = d.create_element("head", Namespace::Html);
        d.append_child(html, head);
        let body = d.create_element("body", Namespace::Html);
        d.append_child(html, body);
        if let Some(title) = title {
            d.set_document_title(&title);
        }
        d
    });
    cap.host.register_detached_document(&host);
    let obj = document_object(&host, ctx)?;
    Ok(JsValue::from(obj))
}

/// Build the global `document`, `console`, `location`, timers; register them
/// on the context. Returns the `document` object.
pub fn install(host: &Rc<DomHost>, opaque_origin: bool, ctx: &mut Context) -> JsResult2<JsObject> {
    host.has_browsing_context.set(true);
    let document_host = Rc::downgrade(host);
    let load = Rc::new(move |url: &str| {
        let host = document_host.upgrade()?;
        crate::script::load_module_resource(&host, url)
    });
    crate::module_loader::install(Some(load), host.mute_errors.clone(), ctx.realm());
    let document = document_object(host, ctx)?;
    let cap = Cap { host: host.clone(), template_depth: 0, document_node: DOCUMENT_NODE };

    ctx.register_global_property(
        js_string!("document"),
        JsValue::from(document.clone()),
        Attribute::all(),
    )?;

    let console = JsObject::with_null_proto();
    for name in ["log", "info", "warn", "error", "debug"] {
        console.create_data_property_or_throw(
            js_string!(name),
            nf(
                NativeFunction::from_copy_closure_with_captures(
                    console_with_level,
                    (name, cap.clone()),
                ),
                ctx,
            ),
            ctx,
        )?;
    }
    ctx.register_global_property(js_string!("console"), JsValue::from(console), Attribute::all())?;

    ctx.register_global_callable(
        js_string!("setTimeout"),
        2,
        NativeFunction::from_copy_closure_with_captures(set_timeout, cap.clone()),
    )?;
    ctx.register_global_callable(
        js_string!("clearTimeout"),
        1,
        NativeFunction::from_copy_closure_with_captures(clear_timeout, cap.clone()),
    )?;
    ctx.register_global_callable(
        js_string!("setInterval"),
        2,
        NativeFunction::from_copy_closure_with_captures(set_interval, cap.clone()),
    )?;
    ctx.register_global_callable(
        js_string!("clearInterval"),
        1,
        NativeFunction::from_copy_closure_with_captures(clear_timeout, cap.clone()),
    )?;
    ctx.register_global_callable(
        js_string!("queueMicrotask"),
        1,
        NativeFunction::from_copy_closure_with_captures(|_, args, cap: &Cap, ctx| {
            let callback = args.first().and_then(JsValue::as_callable)
                .ok_or_else(|| JsNativeError::typ().with_message("queueMicrotask requires a callback"))?;
            let host = cap.host.clone();
            ctx.enqueue_job(PromiseJob::with_realm(move |ctx| {
                if let Err(error) = callback.call(&JsValue::undefined(), &[], ctx) {
                    crate::report_error(&host, ctx, &error);
                }
                Ok(JsValue::undefined())
            }, ctx.realm().clone()).into());
            Ok(JsValue::undefined())
        }, cap.clone()),
    )?;
    ctx.register_global_callable(
        js_string!("alert"),
        1,
        NativeFunction::from_copy_closure_with_captures(alert, cap.clone()),
    )?;

    let location = JsObject::with_null_proto();
    location.define_property_or_throw(
        js_string!("href"),
        PropertyDescriptor::builder()
            .get(nf(
                NativeFunction::from_copy_closure_with_captures(loc_get_href, cap.clone()),
                ctx,
            ))
            .set(nf(
                NativeFunction::from_copy_closure_with_captures(loc_set_href, cap.clone()),
                ctx,
            ))
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    location.create_data_property_or_throw(
        js_string!("toString"),
        nf(NativeFunction::from_copy_closure_with_captures(loc_get_href, cap.clone()), ctx),
        ctx,
    )?;
    location.create_data_property_or_throw(
        js_string!("assign"),
        nf(NativeFunction::from_copy_closure_with_captures(loc_assign, cap.clone()), ctx),
        ctx,
    )?;
    location.create_data_property_or_throw(
        js_string!("replace"),
        nf(NativeFunction::from_copy_closure_with_captures(loc_replace, cap.clone()), ctx),
        ctx,
    )?;
    location.create_data_property_or_throw(
        js_string!("reload"),
        nf(NativeFunction::from_copy_closure_with_captures(loc_reload, cap.clone()), ctx),
        ctx,
    )?;
    {
        let location = &location;
        let cap = &cap;
        let mut accessor = |name: &str,
                            get: fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>| {
            location.define_property_or_throw(
                js_string!(name),
                PropertyDescriptor::builder()
                    .get(nf(NativeFunction::from_copy_closure_with_captures(get, cap.clone()), ctx))
                    .enumerable(true)
                    .configurable(true)
                    .build(),
                ctx,
            )
        };
        accessor("search", loc_get_search)?;

        accessor("pathname", loc_get_pathname)?;
        accessor("host", loc_get_host)?;
        accessor("hostname", loc_get_hostname)?;
        accessor("port", loc_get_port)?;
        accessor("protocol", loc_get_protocol)?;
        accessor("origin", loc_get_origin)?;
    }
    location.define_property_or_throw(
        js_string!("hash"),
        PropertyDescriptor::builder()
            .get(nf(NativeFunction::from_copy_closure_with_captures(loc_get_hash, cap.clone()), ctx))
            .set(nf(NativeFunction::from_copy_closure_with_captures(loc_set_hash, cap.clone()), ctx))
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    let global = ctx.global_object();
    let get_location = NativeFunction::from_copy_closure_with_captures(
        |_, _, location: &JsObject, _| Ok(location.clone().into()), location,
    );
    let set_location = NativeFunction::from_copy_closure_with_captures(loc_set_href, cap.clone());
    global.define_property_or_throw(
        js_string!("location"),
        PropertyDescriptor::builder().get(nf(get_location, ctx)).set(nf(set_location, ctx))
            .enumerable(true).configurable(false).build(),
        ctx,
    )?;

    let window = crate::window_proxy::global_this(ctx);
    ctx.register_global_property(js_string!("window"), window.clone(), Attribute::all())?;
    ctx.register_global_property(js_string!("onload"), JsValue::undefined(), Attribute::all())?;
    for (name, getter) in [
        ("innerWidth", inner_width as fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>),
        ("innerHeight", inner_height),
    ] {
        let getter = NativeFunction::from_copy_closure_with_captures(getter, cap.clone());
        global.define_property_or_throw(
            js_string!(name),
            PropertyDescriptor::builder().get(nf(getter, ctx)).enumerable(true).configurable(true).build(),
            ctx,
        )?;
    }
    let get_dpr = NativeFunction::from_copy_closure_with_captures(
        |_, _, cap: &Cap, _| Ok(cap.host.device_pixel_ratio.get().into()), cap.clone(),
    );
    let replace_dpr = NativeFunction::from_copy_closure_with_captures(
        |_, args, global: &JsObject, ctx| {
            global.define_property_or_throw(js_string!("devicePixelRatio"), PropertyDescriptor::builder()
                .value(args.first().cloned().unwrap_or_else(JsValue::undefined))
                .writable(true).enumerable(true).configurable(true).build(), ctx)?;
            Ok(JsValue::undefined())
        },
        global.clone(),
    );
    global.define_property_or_throw(
        js_string!("devicePixelRatio"),
        PropertyDescriptor::builder().get(nf(get_dpr, ctx)).set(nf(replace_dpr, ctx))
            .enumerable(true).configurable(true).build(),
        ctx,
    )?;

    for name in ["self", "frames"] {
        ctx.register_global_property(js_string!(name), window.clone(), Attribute::all())?;
    }
    install_window_relationships(&global, &cap, ctx)?;

    // navigator / screen / history
    let navigator = JsObject::with_null_proto();
    let ua = donnatella_net::user_agent();
    for (k, v) in [
        ("userAgent", ua.as_str()),
        ("appName", "Netscape"),
        ("appVersion", "5.0"),
        ("platform", donnatella_net::platform()),
        ("language", "en-US"),
        ("vendor", ""),
        ("product", "Gecko"),
    ] {
        navigator.create_data_property_or_throw(js_string!(k), JsValue::from(JsString::from(v)), ctx)?;
    }
    navigator.create_data_property_or_throw(js_string!("cookieEnabled"), JsValue::from(true), ctx)?;
    picker::install_user_activation(&navigator, &host, ctx)?;
    let langs = JsArray::from_iter(["en-US", "en"].map(|tag| JsValue::from(JsString::from(tag))), ctx);
    navigator.create_data_property_or_throw(js_string!("languages"), JsValue::from(langs), ctx)?;
    // no plugins: empty, but present, since older libraries index into them
    for name in ["mimeTypes", "plugins"] {
        let empty = JsArray::from_iter([], ctx);
        navigator.create_data_property_or_throw(js_string!(name), JsValue::from(empty), ctx)?;
    }
    ctx.register_global_property(js_string!("navigator"), JsValue::from(navigator), Attribute::all())?;

    let screen = JsObject::with_null_proto();
    for (k, v) in [("width", 1920), ("height", 1080), ("availWidth", 1920), ("availHeight", 1040), ("colorDepth", 24)] {
        screen.create_data_property_or_throw(js_string!(k), JsValue::from(v), ctx)?;
    }
    ctx.register_global_property(js_string!("screen"), JsValue::from(screen), Attribute::all())?;

    let history = JsObject::with_null_proto();
    let length = NativeFunction::from_copy_closure_with_captures(
        |_, _, cap: &Cap, _| Ok(JsValue::from(cap.host.child_history_length.get().unwrap_or(1) as u32)),
        cap.clone(),
    );
    history.define_property_or_throw(js_string!("length"),
        PropertyDescriptor::builder().get(nf(length, ctx)).enumerable(true).configurable(true).build(), ctx)?;
    let state = NativeFunction::from_copy_closure_with_captures(
        |_, _, cap: &Cap, _| Ok(cap.host.child_history_state.borrow().clone()), cap.clone(),
    );
    history.define_property_or_throw(js_string!("state"),
        PropertyDescriptor::builder().get(nf(state, ctx)).enumerable(true).configurable(true).build(), ctx)?;
    let restoration = NativeFunction::from_copy_closure_with_captures(
        |_, _, cap: &Cap, ctx| {
            let Some(mode) = cap.host.history_scroll_restoration.get() else {
                return Ok(JsValue::undefined());
            };
            if document_global(&cap.host).is_none() {
                return Err(crate::window_proxy::security_error(ctx));
            }
            Ok(match mode {
                crate::HistoryScrollRestoration::Auto => js_string!("auto").into(),
                crate::HistoryScrollRestoration::Manual => js_string!("manual").into(),
            })
        }, cap.clone(),
    );
    let set_restoration = NativeFunction::from_copy_closure_with_captures(history_set_scroll_restoration, cap.clone());
    history.define_property_or_throw(js_string!("scrollRestoration"), PropertyDescriptor::builder()
        .get(nf(restoration, ctx)).set(nf(set_restoration, ctx)).enumerable(true).configurable(true).build(), ctx)?;
    for (name, function) in [
        ("back", NativeFunction::from_copy_closure_with_captures(|_, _, cap: &Cap, ctx| history_traverse(cap, -1, ctx), cap.clone())),
        ("forward", NativeFunction::from_copy_closure_with_captures(|_, _, cap: &Cap, ctx| history_traverse(cap, 1, ctx), cap.clone())),
        ("go", NativeFunction::from_copy_closure_with_captures(history_go, cap.clone())),
        ("pushState", NativeFunction::from_copy_closure_with_captures(history_push_state, cap.clone())),
        ("replaceState", NativeFunction::from_copy_closure_with_captures(history_replace_state, cap.clone())),
    ] {
        history.create_data_property_or_throw(js_string!(name), nf(function, ctx), ctx)?;
    }
    ctx.register_global_property(js_string!("history"), JsValue::from(history), Attribute::all())?;

    // localStorage / sessionStorage (Web Storage API)
    let local_storage = make_storage_object(&cap, false, ctx)?;
    ctx.register_global_property(js_string!("localStorage"), JsValue::from(local_storage), Attribute::all())?;
    let session_storage = make_storage_object(&cap, true, ctx)?;
    ctx.register_global_property(js_string!("sessionStorage"), JsValue::from(session_storage), Attribute::all())?;

    // Events exposed on the window use the shared listener registry.
    ctx.register_global_callable(
        js_string!("addEventListener"),
        2,
        NativeFunction::from_copy_closure_with_captures(window_add_event_listener, cap.clone()),
    )?;
    ctx.register_global_callable(
        js_string!("removeEventListener"),
        2,
        NativeFunction::from_copy_closure_with_captures(window_remove_event_listener, cap.clone()),
    )?;
    ctx.register_global_callable(
        js_string!("dispatchEvent"),
        1,
        NativeFunction::from_copy_closure_with_captures(window_dispatch_event, cap.clone()),
    )?;

    // `onload` and `onerror` stay plain properties, read where they are raised
    let window_events = ["hashchange", "popstate", "pagehide", "formdata", "click", "select", "selectionchange"].iter()
        .chain(crate::events::HANDLER_EVENTS.iter().filter(|&&event| !matches!(event, "load" | "error")));
    for &kind in window_events {
        let capture = (cap.clone(), kind);
        global.define_property_or_throw(
            JsString::from(format!("on{kind}")),
            PropertyDescriptor::builder()
                .get(nf(NativeFunction::from_copy_closure_with_captures(
                    |_, _, (cap, kind): &(Cap, &'static str), _| {
                        Ok(cap.host.element_handler(crate::hashchange::WINDOW_TARGET, kind))
                    },
                    capture.clone(),
                ), ctx))
                .set(nf(NativeFunction::from_copy_closure_with_captures(
                    |_, args, (cap, kind): &(Cap, &'static str), _| {
                        cap.host.set_element_handler(crate::hashchange::WINDOW_TARGET, kind,
                            args.first().cloned().unwrap_or_else(JsValue::null));
                        Ok(JsValue::undefined())
                    },
                    capture,
                ), ctx))
                .enumerable(true).configurable(true).build(),
            ctx,
        )?;
    }

    // getComputedStyle: measured box values, else the inline style
    ctx.register_global_callable(
        js_string!("getComputedStyle"),
        1,
        NativeFunction::from_copy_closure_with_captures(get_computed_style, cap.clone()),
    )?;

    // Animation callbacks run before the front end takes a render snapshot.
    ctx.register_global_callable(
        js_string!("requestAnimationFrame"),
        1,
        NativeFunction::from_copy_closure_with_captures(raf, cap.clone()),
    )?;
    ctx.register_global_callable(
        js_string!("cancelAnimationFrame"),
        1,
        NativeFunction::from_copy_closure_with_captures(cancel_raf, cap.clone()),
    )?;
    {
        // performance.now()/timeOrigin and viewport scrolling.
        let performance = JsObject::with_null_proto();
        performance.create_data_property_or_throw(
            js_string!("now"),
            nf(
                NativeFunction::from_copy_closure_with_captures(
                    |_t, _args, cap: &Cap, _ctx| {
                        Ok(JsValue::from(cap.host.time_origin.elapsed().as_secs_f64() * 1000.0))
                    },
                    cap.clone(),
                ),
                ctx,
            ),
            ctx,
        )?;
        performance.create_data_property_or_throw(
            js_string!("timeOrigin"),
            JsValue::from(0),
            ctx,
        )?;
        ctx.register_global_property(js_string!("performance"), JsValue::from(performance), Attribute::all())?;
        for (name, method) in [
            ("scrollTo", geometry::window_scroll_to as DocumentMethod),
            ("scroll", geometry::window_scroll_to),
            ("scrollBy", geometry::window_scroll_by),
        ] {
            ctx.register_global_callable(
                js_string!(name),
                2,
                NativeFunction::from_copy_closure_with_captures(method, cap.clone()),
            )?;
        }
        for (name, axis) in [("scrollX", 0), ("scrollY", 1), ("pageXOffset", 0), ("pageYOffset", 1)] {
            global.define_property_or_throw(
                js_string!(name),
                PropertyDescriptor::builder()
                    .get(nf(NativeFunction::from_copy_closure_with_captures(
                        |_, _, (cap, axis): &(Cap, usize), _| {
                            Ok(cap.host.scroll_position(DOCUMENT_NODE)[*axis].into())
                        }, (cap.clone(), axis),
                    ), ctx))
                    .enumerable(true).configurable(true).build(),
                ctx,
            )?;
        }
        // AbortController stub: scripts use it to cancel fetches/observers;
        // nothing here actually aborts, but the shape must exist.
        let abort_ctor = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(abort_controller_ctor, cap.clone()),
        )
        .name(js_string!("AbortController"))
        .constructor(true)
        .build();
        ctx.register_global_property(
            js_string!("AbortController"),
            JsValue::from(abort_ctor),
            Attribute::all(),
        )?;
    }
    ctx.register_global_callable(
        js_string!("confirm"),
        1,
        NativeFunction::from_fn_ptr(confirm_fn),
    )?;
    ctx.register_global_callable(
        js_string!("prompt"),
        1,
        NativeFunction::from_fn_ptr(prompt_fn),
    )?;

    // window.origin serializes opaque origins as "null".
    {
        let origin = if opaque_origin {
            "null".to_owned()
        } else {
            ctx.realm().host_defined().get::<crate::Origin>()
                .map_or_else(|| "null".into(), crate::Origin::serialize)
        };
        ctx.register_global_property(
            js_string!("origin"),
            JsValue::from(JsString::from(origin)),
            Attribute::all(),
        )?;
    }

    // Node / Element / HTMLElement constructors (with the node-type
    // constants) and their prototype chain are installed by metadata::install.
    metadata::install(ctx, &cap, host.doc.borrow().legacy_html_compatibility)?;
    parser::install(&cap, &document, ctx)?;
    crate::dom_exception::install(ctx)?;
    crate::url::install(ctx)?;
    shadow::install(&cap, &document, ctx)?;
    table::install_collection_interface(ctx)?;
    stylesheet::install(ctx)?;
    table::install_query_list_prototype(ctx)?;
    crate::canvas::install_paints(ctx)?;
    crate::canvas::bitmap::install(&cap, ctx)?;
    crate::canvas::offscreen::install(host, ctx)?;
    ctx.register_global_class::<crate::canvas::raster::ImageData>()?;
    crate::blob::install(ctx)?;
    crate::form_data::install(ctx)?;
    file_list::install(ctx)?;
    data_transfer::install(host, ctx)?;

    let image_prototype = metadata::Interface::Image.prototype(ctx).expect("image prototype installed");
    let image_ctor = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure_with_captures(image_ctor, cap.clone()))
        .name(js_string!("Image"))
        .constructor(true)
        .build();
    image_ctor.define_property_or_throw(js_string!("prototype"), PropertyDescriptor::builder().value(image_prototype).build(), ctx)?;
    ctx.register_global_property(js_string!("Image"), image_ctor, Attribute::WRITABLE | Attribute::CONFIGURABLE)?;
    selection::install_option_constructor(&cap, ctx)?;

    // Event/CustomEvent constructors with real prototypes (installed before
    // toggle_event/hashchange/popstate, which chain their prototypes from
    // Event.prototype).
    install_event_interfaces(ctx, &cap)?;
    error_event::install(ctx, &cap)?;
    text_tracks::install(ctx, &cap)?;
    media_playback::install(ctx)?;
    crate::toggle_event::install(ctx)?;
    crate::hashchange::install(ctx)?;
    crate::popstate::install(ctx)?;

    Ok(document)
}

fn noop_fn(_t: &JsValue, _a: &[JsValue], _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::undefined())
}

fn confirm_fn(_t: &JsValue, _a: &[JsValue], _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(true))
}

fn prompt_fn(_t: &JsValue, _a: &[JsValue], _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(JsString::default()))
}

fn image_ctor(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let width = args.first().filter(|value| !value.is_undefined()).map(|value| value.to_u32(ctx)).transpose()?;
    let height = args.get(1).filter(|value| !value.is_undefined()).map(|value| value.to_u32(ctx)).transpose()?;
    let node = {
        let mut doc = cap.host.doc.borrow_mut();
        let node = doc.create_element("img", Namespace::Html);
        for (attr, dimension) in [("width", width), ("height", height)] {
            if let Some(dimension) = dimension {
                doc.set_attribute(node, attr, &dimension.to_string());
            }
        }
        node
    };
    node_to_js(&cap.host, node, ctx)
}

/// `Event.prototype` / `CustomEvent.prototype`, stored in the realm so
/// `event_ctor` can root instances at them (`instanceof Event`).
#[derive(Trace, Finalize, JsData)]
struct EventPrototypes {
    event: JsObject,
    custom: JsObject,
    form_data: JsObject,
    page_transition: JsObject,
}

/// Install the `Event` and `CustomEvent` constructors. boa's
/// `FunctionObjectBuilder` does not create a `prototype` property, so this
/// builds both by hand; `CustomEvent.prototype` chains from `Event.prototype`.
fn install_event_interfaces(ctx: &mut Context, cap: &Cap) -> JsResult2<()> {
    let object_proto = ctx.intrinsics().constructors().object().prototype();
    let event_proto = JsObject::from_proto_and_data(
        object_proto,
        boa_engine::builtins::object::OrdinaryObject,
    );
    let custom_proto = JsObject::from_proto_and_data(
        event_proto.clone(),
        boa_engine::builtins::object::OrdinaryObject,
    );
    let form_data_proto = JsObject::from_proto_and_data(event_proto.clone(), boa_engine::builtins::object::OrdinaryObject);
    let page_transition_proto = JsObject::from_proto_and_data(event_proto.clone(), boa_engine::builtins::object::OrdinaryObject);
    for (name, proto, ctor, length) in [
        ("Event", &event_proto, event_ctor as fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>, 1usize),
        ("CustomEvent", &custom_proto, custom_event_ctor, 1usize),
        ("FormDataEvent", &form_data_proto, formdata_event_ctor, 2usize),
        ("PageTransitionEvent", &page_transition_proto, page_transition_event_ctor, 1usize),
    ] {
        let function = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure_with_captures(ctor, cap.clone()),
        )
        .name(js_string!(name))
        .length(length)
        .constructor(true)
        .build();
        install_event_constructor(name, proto, &function, ctx)?;
        if name == "Event" {
            for (name, phase) in [("NONE", 0), ("CAPTURING_PHASE", 1), ("AT_TARGET", 2), ("BUBBLING_PHASE", 3)] {
                let key = js_string!(name);
                let descriptor = PropertyDescriptor::builder().value(phase).enumerable(true).build();
                function.define_property_or_throw(key.clone(), descriptor.clone(), ctx)?;
                proto.define_property_or_throw(key, descriptor, ctx)?;
            }
        }
    }
    let get_form_data = FunctionObjectBuilder::new(
        ctx.realm(), NativeFunction::from_fn_ptr(formdata_event_data),
    ).name(js_string!("get formData")).build();
    form_data_proto.define_property_or_throw(
        js_string!("formData"),
        PropertyDescriptor::builder().get(get_form_data).enumerable(true).configurable(true).build(),
        ctx,
    )?;
    crate::events::install_methods(&event_proto, ctx)?;
    crate::events::install_window_event(ctx)?;
    for (name, proto, length, method) in [
        ("initEvent", &event_proto, 1, init_event as boa_engine::native_function::NativeFunctionPointer),
        ("initCustomEvent", &custom_proto, 1, init_custom_event),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(method))
            .name(JsString::from(name)).length(length).build();
        proto.define_property_or_throw(JsString::from(name),
            PropertyDescriptor::builder().value(function).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    }
    ui_events::install(ctx, cap, &event_proto)?;
    command_event::install(ctx, cap, &event_proto)?;
    submit_event::install(ctx, cap, &event_proto)?;
    ctx.realm().host_defined_mut().insert(EventPrototypes {
        event: event_proto, custom: custom_proto, form_data: form_data_proto, page_transition: page_transition_proto,
    });
    Ok(())
}

fn init_event(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let event = this.as_object().ok_or_else(|| JsNativeError::typ().with_message("Expected an Event"))?;
    let ty = required_string(args, ctx)?;
    if crate::events::is_dispatching(ctx, &event) {
        return Ok(JsValue::undefined());
    }
    let flag = |index: usize| args.get(index).is_some_and(JsValue::to_boolean);
    for (name, value) in [
        ("type", JsString::from(ty.as_str()).into()),
        ("bubbles", JsValue::from(flag(1))),
        ("cancelable", JsValue::from(flag(2))),
        ("defaultPrevented", JsValue::from(false)),
        ("cancelBubble", JsValue::from(false)),
        ("target", JsValue::null()),
    ] {
        event.set(JsString::from(name), value, true, ctx)?;
    }
    crate::events::mark_uninitialized(ctx, &event, false)?;
    Ok(JsValue::undefined())
}

fn init_custom_event(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let event = this.as_object().ok_or_else(|| JsNativeError::typ().with_message("Expected an Event"))?;
    let busy = crate::events::is_dispatching(ctx, &event);
    init_event(this, args, ctx)?;
    if !busy {
        event.set(js_string!("detail"), args.get(3).cloned().unwrap_or_else(JsValue::null), true, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn install_event_constructor(name: &str, proto: &JsObject, function: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    function.define_property_or_throw(
        js_string!("prototype"),
        PropertyDescriptor::builder().value(proto.clone()).build(),
        ctx,
    )?;
    proto.define_property_or_throw(
        js_string!("constructor"),
        PropertyDescriptor::builder()
            .value(function.clone())
            .writable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    proto.define_property_or_throw(
        boa_engine::symbol::JsSymbol::to_string_tag(),
        PropertyDescriptor::builder()
            .value(js_string!(name))
            .configurable(true)
            .build(),
        ctx,
    )?;
    ctx.register_global_property(
        js_string!(name),
        JsValue::from(function.clone()),
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )?;
    Ok(())
}

/// Read the common EventInit options in Web IDL dictionary order.
fn event_options(options: Option<&JsValue>, ctx: &mut Context) -> JsResult2<(bool, bool, bool)> {
    let Some(obj) = options.and_then(JsValue::as_object) else {
        return Ok((false, false, false));
    };
    let bubbles = obj.get(js_string!("bubbles"), ctx)?.to_boolean();
    let cancelable = obj.get(js_string!("cancelable"), ctx)?.to_boolean();
    let composed = obj.get(js_string!("composed"), ctx)?.to_boolean();
    Ok((bubbles, cancelable, composed))
}

/// Shared `Event`/`CustomEvent` instance construction.
fn build_event_object(
    ctx: &mut Context,
    cap: &Cap,
    custom: bool,
    ty: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    detail: JsValue,
) -> JsResult2<JsValue> {
    let proto = ctx.realm().host_defined().get::<EventPrototypes>().map(|p| {
        if custom { p.custom.clone() } else { p.event.clone() }
    });
    let ev = match proto {
        Some(proto) => JsObject::from_proto_and_data(
            proto,
            boa_engine::builtins::object::OrdinaryObject,
        ),
        None => JsObject::with_object_proto(ctx.intrinsics()),
    };
    initialize_event(&ev, ctx, &cap.host, ty, (bubbles, cancelable, composed), false)?;
    if custom {
        ev.create_data_property_or_throw(js_string!("detail"), detail, ctx)?;
    }
    Ok(JsValue::from(ev))
}

fn initialize_event(
    ev: &JsObject, ctx: &mut Context, host: &DomHost, ty: &str, options: (bool, bool, bool), trusted: bool,
) -> JsResult2<()> {
    let (bubbles, cancelable, composed) = options;
    ev.create_data_property_or_throw(js_string!("type"), JsValue::from(JsString::from(ty)), ctx)?;
    ev.create_data_property_or_throw(js_string!("bubbles"), JsValue::from(bubbles), ctx)?;
    ev.create_data_property_or_throw(js_string!("cancelable"), JsValue::from(cancelable), ctx)?;
    ev.create_data_property_or_throw(js_string!("composed"), JsValue::from(composed), ctx)?;
    ev.create_data_property_or_throw(js_string!("defaultPrevented"), JsValue::from(false), ctx)?;
    ev.create_data_property_or_throw(js_string!("target"), JsValue::null(), ctx)?;
    ev.create_data_property_or_throw(js_string!("currentTarget"), JsValue::null(), ctx)?;
    ev.create_data_property_or_throw(js_string!("eventPhase"), JsValue::from(0), ctx)?;
    let now = host.time_origin.elapsed().as_secs_f64() * 1000.0;
    ev.create_data_property_or_throw(js_string!("timeStamp"), JsValue::from(now), ctx)?;
    ev.create_data_property_or_throw(js_string!("cancelBubble"), JsValue::from(false), ctx)?;
    let prevent = nf(
        NativeFunction::from_copy_closure(|this, _, ctx| {
            if let Some(ev) = this.as_object() {
                if crate::events::may_cancel(ctx, &ev)? {
                    ev.set(js_string!("defaultPrevented"), JsValue::from(true), true, ctx)?;
                }
            }
            Ok(JsValue::undefined())
        }),
        ctx,
    );
    ev.create_data_property_or_throw(js_string!("preventDefault"), prevent, ctx)?;
    let stop = nf(
        NativeFunction::from_copy_closure(|this, _, ctx| {
            if let Some(ev) = this.as_object() {
                ev.set(js_string!("cancelBubble"), JsValue::from(true), true, ctx)?;
            }
            Ok(JsValue::undefined())
        }),
        ctx,
    );
    ev.create_data_property_or_throw(js_string!("stopPropagation"), stop, ctx)?;
    let trusted = if ev.is::<FormDataEventData>() {
        let get = nf(NativeFunction::from_fn_ptr(formdata_event_is_trusted), ctx);
        PropertyDescriptor::builder().get(get).enumerable(true).build()
    } else if ev.is::<command_event::CommandEventData>() {
        let get = nf(NativeFunction::from_fn_ptr(command_event::get_is_trusted), ctx);
        PropertyDescriptor::builder().get(get).enumerable(true).build()
    } else if ev.is::<submit_event::SubmitEventData>() {
        let get = nf(NativeFunction::from_fn_ptr(submit_event::get_is_trusted), ctx);
        PropertyDescriptor::builder().get(get).enumerable(true).build()
    } else {
        PropertyDescriptor::builder().value(trusted).enumerable(true).build()
    };
    ev.define_property_or_throw(js_string!("isTrusted"), trusted, ctx)?;
    Ok(())
}

pub(crate) fn simple_event(
    ctx: &mut Context, host: &DomHost, kind: &str, bubbles: bool, trusted: bool,
) -> JsResult2<JsObject> {
    simple_event_with_options(ctx, host, kind, (bubbles, false, false), trusted)
}

fn simple_event_with_options(
    ctx: &mut Context, host: &DomHost, kind: &str, options: (bool, bool, bool), trusted: bool,
) -> JsResult2<JsObject> {
    let proto = ctx.realm().host_defined().get::<EventPrototypes>().expect("installed Event prototypes").event.clone();
    let object = JsObject::from_proto_and_data(proto, boa_engine::builtins::object::OrdinaryObject);
    initialize_event(&object, ctx, host, kind, options, trusted)?;
    Ok(object)
}

/// Check an event constructor was called properly, returning the prototype
/// a subclass asked for.
fn event_new_target(new_target: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<Option<JsObject>> {
    let Some(new_target) = new_target.as_object() else {
        return Err(JsNativeError::typ().with_message("Event constructors require 'new'").into());
    };
    if args.is_empty() {
        return Err(JsNativeError::typ().with_message("An event type is required").into());
    }
    Ok(new_target.get(js_string!("prototype"), ctx)?.as_object())
}

fn with_prototype(event: JsValue, prototype: Option<JsObject>) -> JsValue {
    if let (Some(object), Some(prototype)) = (event.as_object(), prototype) {
        object.set_prototype(Some(prototype));
    }
    event
}

fn event_ctor(new_target: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let prototype = event_new_target(new_target, args, ctx)?;
    let ty = arg_string(args, 0, ctx)?;
    let (bubbles, cancelable, composed) = event_options(args.get(1), ctx)?;
    let event = build_event_object(ctx, cap, false, &ty, bubbles, cancelable, composed, JsValue::undefined())?;
    Ok(with_prototype(event, prototype))
}

pub(crate) fn page_transition_event(
    ctx: &mut Context, host: &DomHost, kind: &str, options: (bool, bool, bool),
    persisted: bool, trusted: bool,
) -> JsResult2<JsObject> {
    let proto = ctx.realm().host_defined().get::<EventPrototypes>()
        .expect("installed Event prototypes").page_transition.clone();
    let object = JsObject::from_proto_and_data(proto, boa_engine::builtins::object::OrdinaryObject);
    initialize_event(&object, ctx, host, kind, options, trusted)?;
    object.define_property_or_throw(js_string!("persisted"),
        PropertyDescriptor::builder().value(persisted).enumerable(true).build(), ctx)?;
    Ok(object)
}

fn page_transition_event_ctor(
    new_target: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context,
) -> JsResult2<JsValue> {
    let prototype = event_new_target(new_target, args, ctx)?;
    let kind = arg_string(args, 0, ctx)?;
    let options = event_options(args.get(1), ctx)?;
    let persisted = args.get(1).and_then(JsValue::as_object)
        .map(|init| init.get(js_string!("persisted"), ctx)).transpose()?
        .is_some_and(|value| value.to_boolean());
    let event = page_transition_event(ctx, &cap.host, &kind, options, persisted, false)?;
    Ok(with_prototype(event.into(), prototype))
}

fn formdata_event_ctor(new_target: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    if !new_target.is_object() || args.len() < 2 {
        return Err(JsNativeError::typ().with_message("FormDataEvent requires a type and FormDataEventInit").into());
    }
    let ty = args[0].to_string(ctx)?.to_std_string_lossy();
    let init = args[1].as_object().ok_or_else(|| JsNativeError::typ().with_message("Expected FormDataEventInit"))?;
    let options = event_options(args.get(1), ctx)?;
    let data = init.get(js_string!("formData"), ctx)?;
    let data = data.as_object().filter(crate::form_data::is_form_data)
        .ok_or_else(|| JsNativeError::typ().with_message("Expected FormData"))?;
    Ok(formdata_event(&cap.host, &ty, data, options, false, ctx)?.into())
}

#[derive(Trace, Finalize, JsData)]
pub(crate) struct FormDataEventData {
    data: JsObject,
    #[unsafe_ignore_trace]
    pub(crate) trusted: Cell<bool>,
}

fn formdata_event_is_trusted(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    this.as_object()
        .and_then(|object| object.downcast_ref::<FormDataEventData>().map(|event| event.trusted.get().into()))
        .ok_or_else(|| JsNativeError::typ().with_message("Expected FormDataEvent").into())
}

fn formdata_event_data(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult2<JsValue> {
    this.as_object()
        .and_then(|object| object.downcast_ref::<FormDataEventData>().map(|event| event.data.clone().into()))
        .ok_or_else(|| JsNativeError::typ().with_message("Expected FormDataEvent").into())
}

pub(crate) fn formdata_event(
    host: &DomHost, ty: &str, data: JsObject, options: (bool, bool, bool), trusted: bool,
    ctx: &mut Context,
) -> JsResult2<JsObject> {
    let prototype = ctx.realm().host_defined().get::<EventPrototypes>().expect("installed Event prototypes").form_data.clone();
    let event = JsObject::from_proto_and_data(prototype, FormDataEventData { data, trusted: Cell::new(trusted) }).upcast();
    initialize_event(&event, ctx, host, ty, options, trusted)?;
    Ok(event)
}

fn custom_event_ctor(new_target: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let prototype = event_new_target(new_target, args, ctx)?;
    let ty = arg_string(args, 0, ctx)?;
    let (bubbles, cancelable, composed) = event_options(args.get(1), ctx)?;
    let detail = match args.get(1).and_then(JsValue::as_object) {
        Some(options) => options.get(js_string!("detail"), ctx)?,
        None => JsValue::null(),
    };
    let detail = if detail.is_undefined() { JsValue::null() } else { detail };
    let event = build_event_object(ctx, cap, true, &ty, bubbles, cancelable, composed, detail)?;
    Ok(with_prototype(event, prototype))
}

fn raf(_t: &JsValue, args: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let callback = args.first().filter(|callback| callback.as_callable().is_some())
        .ok_or_else(|| JsNativeError::typ().with_message("requestAnimationFrame needs a callback"))?;
    let id = cap.host.next_timer.get();
    cap.host.next_timer.set(id + 1);
    cap.host.animation_frames.borrow_mut().push((id, callback.clone()));
    Ok(JsValue::from(id as i64))
}

fn cancel_raf(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    if let Some(id) = args.first() {
        let id = u64::from(id.to_u32(ctx)?);
        cap.host.animation_frames.borrow_mut().retain(|(current, _)| *current != id);
    }
    Ok(JsValue::undefined())
}

fn get_computed_style(_t: &JsValue, args: &[JsValue], _cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let element = args.first().and_then(|value| element_cap(value, ctx));
    match element {
        Some(element) => crate::style::computed(element, args.get_or_undefined(1), ctx),
        None => Ok(JsValue::from(JsObject::with_null_proto())),
    }
}

fn abort_controller_ctor(_t: &JsValue, _args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let ctrl = JsObject::with_null_proto();
    let signal = JsObject::with_null_proto();
    signal.create_data_property_or_throw(js_string!("aborted"), JsValue::from(false), ctx)?;
    for name in ["addEventListener", "removeEventListener"] {
        signal.create_data_property_or_throw(
            js_string!(name),
            nf(NativeFunction::from_fn_ptr(noop_fn), ctx),
            ctx,
        )?;
    }
    let abort = nf(
        NativeFunction::from_copy_closure_with_captures(
            |_t, _args, signal: &JsObject, ctx: &mut Context| {
                signal.set(js_string!("aborted"), JsValue::from(true), true, ctx)?;
                Ok(JsValue::undefined())
            },
            signal.clone(),
        ),
        ctx,
    );
    ctrl.create_data_property_or_throw(js_string!("abort"), abort, ctx)?;
    ctrl.create_data_property_or_throw(js_string!("signal"), JsValue::from(signal), ctx)?;
    let _ = cap;
    Ok(JsValue::from(ctrl))
}

fn inner_width(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(cap.host.window_viewport().0.round()))
}

fn inner_height(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(cap.host.window_viewport().1.round()))
}

fn console_with_level(
    _this: &JsValue,
    args: &[JsValue],
    (level, cap): &(&'static str, Cap),
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    let parts: Vec<String> = args
        .iter()
        .map(|a| {
            a.to_string(ctx)
                .map(|s| s.to_std_string_escaped())
                .unwrap_or_default()
        })
        .collect();
    let msg = parts.join(" ");
    eprintln!("[console.{}] {}", level, msg);
    cap.host.push_console(level, msg);
    Ok(JsValue::undefined())
}

fn set_timeout(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    schedule_window_timer(args, &cap.host, false, ctx)
}

fn set_interval(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    schedule_window_timer(args, &cap.host, true, ctx)
}

enum TimerHandler {
    Function(JsObject),
    Script(JsString),
}

fn convert_timer_arguments(args: &[JsValue], ctx: &mut Context) -> JsResult2<(TimerHandler, u64)> {
    let handler = args.first().ok_or_else(|| JsNativeError::typ().with_message("Missing timer handler"))?;
    let handler = match handler.as_callable() {
        Some(callback) => TimerHandler::Function(callback),
        None => TimerHandler::Script(handler.to_string(ctx)?),
    };
    let delay = args.get_or_undefined(1).to_i32(ctx)?.max(0) as u64;
    Ok((handler, delay))
}

pub(crate) fn detached_set_timer(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    convert_timer_arguments(args, ctx)?;
    Ok(JsValue::from(0))
}

pub(crate) fn detached_clear_timer(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    args.get_or_undefined(0).to_i32(ctx)?;
    Ok(JsValue::undefined())
}

fn schedule_window_timer(
    args: &[JsValue], host: &Rc<DomHost>, repeating: bool, ctx: &mut Context,
) -> JsResult2<JsValue> {
    let converted;
    let args = if args.first().is_some_and(|value| value.as_callable().is_none()) {
        let source = crate::trusted_types::convert(host, &args[0], "TrustedScript", if repeating { "Window setInterval" } else { "Window setTimeout" }, ctx)?;
        converted = std::iter::once(JsValue::from(JsString::from(source))).chain(args.iter().skip(1).cloned()).collect::<Vec<_>>();
        converted.as_slice()
    } else { args };
    let (handler, delay) = convert_timer_arguments(args, ctx)?;
    if host.retired.get() || !host.has_browsing_context.get() {
        return Ok(JsValue::from(0));
    }
    let callback = match handler {
        TimerHandler::Function(callback) => {
            let arguments = args.get(2..).unwrap_or_default().to_vec();
            timer_function_callback(host, callback, arguments, ctx)
        }
        TimerHandler::Script(source) => {
            let Some(callback) = timer_script_callback(host, source, ctx) else {
                return Ok(JsValue::from(0));
            };
            callback
        }
    };
    // A zero-delay interval is due immediately, then yields between ticks.
    let id = host.schedule_timer_repeat(delay, callback, repeating.then(|| delay.max(1)));
    Ok(JsValue::from(id as i64))
}

#[derive(Trace, Finalize)]
struct TimerFunction {
    #[unsafe_ignore_trace]
    host: Weak<DomHost>,
    callback: JsObject,
    arguments: Vec<JsValue>,
}

fn timer_function_callback(
    host: &Rc<DomHost>, callback: JsObject, arguments: Vec<JsValue>, ctx: &mut Context,
) -> JsValue {
    let function = TimerFunction { host: Rc::downgrade(host), callback, arguments };
    in_document_realm(host, ctx, |ctx| {
        nf(NativeFunction::from_copy_closure_with_captures(
            |_, _, function, ctx| {
                let Some(host) = function.host.upgrade() else { return Ok(JsValue::undefined()) };
                if host.retired.get() || !host.doc.borrow().scripting_enabled {
                    return Ok(JsValue::undefined());
                }
                let Some(window) = document_window(&host) else { return Ok(JsValue::undefined()) };
                if let Err(error) = function.callback.call(&window.into(), &function.arguments, ctx) {
                    let realm = function.callback.downcast_ref::<boa_engine::builtins::function::OrdinaryFunction>()
                        .map(|function| function.realm().clone());
                    if let Some(realm) = realm {
                        if let Some(reporting_host) = crate::WindowProxy::host_for_realm(&realm) {
                            crate::report_timer_error(&reporting_host, ctx, &error, false);
                        } else {
                            host.push_console("error", crate::console_error(ctx, &error));
                        }
                    } else {
                        // Boa does not expose bound or proxy function realms.
                        crate::report_timer_error(&host, ctx, &error, true);
                    }
                }
                Ok(JsValue::undefined())
            },
            function,
        ), ctx)
    })
}

#[derive(Trace, Finalize)]
struct TimerScript {
    #[unsafe_ignore_trace]
    host: Weak<DomHost>,
    source: JsString,
    #[unsafe_ignore_trace]
    base: Option<PathBuf>,
}

fn timer_script_callback(host: &Rc<DomHost>, source: JsString, ctx: &mut Context) -> Option<JsValue> {
    let realm = document_realm(host)?;
    ctx.host_hooks().ensure_can_compile_strings(realm, &[], &source, false, ctx).ok()?;
    let base = ctx.get_active_script_or_module()
        .map(boa_engine::module::Referrer::from)
        .and_then(|referrer| referrer.path().map(PathBuf::from))
        .filter(|path| !path.as_os_str().is_empty());
    let script = TimerScript { host: Rc::downgrade(host), source, base };
    Some(in_document_realm(host, ctx, |ctx| {
        nf(NativeFunction::from_copy_closure_with_captures(
            |_, _, script, ctx| {
                let Some(host) = script.host.upgrade() else { return Ok(JsValue::undefined()) };
                if host.retired.get() || !host.doc.borrow().scripting_enabled {
                    return Ok(JsValue::undefined());
                }
                let units = script.source.as_str().to_vec();
                let source = boa_engine::Source::from_utf16(&units);
                let fallback_base = script.base.is_none().then(|| {
                    // Without an initiating script use the current API base.
                    let doc = host.doc.borrow();
                    let fallback = doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok());
                    donnatella_render::resolve_document_base(&doc, fallback.as_ref())
                        .map(|url| PathBuf::from(url.to_string()))
                }).flatten();
                let base = script.base.as_deref().or(fallback_base.as_deref());
                let result = match base {
                    Some(base) => ctx.eval(source.with_path(base)),
                    None => ctx.eval(source),
                };
                if let Err(error) = result {
                    crate::report_timer_error(&host, ctx, &error, false);
                }
                Ok(JsValue::undefined())
            },
            script,
        ), ctx)
    }))
}

fn clear_timeout(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let id = args.get_or_undefined(0).to_i32(ctx)?;
    if id > 0 {
        cap.host.cancel_timer(id as u64);
    }
    Ok(JsValue::undefined())
}

fn alert(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let msg = arg_string(args, 0, ctx)?;
    eprintln!("[alert] {}", msg);
    cap.host.push_console("alert", msg);
    Ok(JsValue::undefined())
}

fn install_window_relationships(global: &JsObject, cap: &Cap, ctx: &mut Context) -> JsResult2<()> {
    type Getter = fn(&JsValue, &[JsValue], &Cap, &mut Context) -> JsResult2<JsValue>;
    for (name, getter) in [
        ("parent", window_parent as Getter),
        ("top", window_top),
        ("frameElement", window_frame_element),
        ("length", window_length),
        ("name", window_name),
    ] {
        let get = nf(NativeFunction::from_copy_closure_with_captures(getter, cap.clone()), ctx);
        let mut descriptor = PropertyDescriptor::builder().get(get)
            .configurable(name != "top").enumerable(true);
        if matches!(name, "parent" | "length") {
            let set = nf(NativeFunction::from_copy_closure_with_captures(
                replace_window_relationship, (cap.clone(), name),
            ), ctx);
            descriptor = descriptor.set(set);
        }
        if name == "name" {
            let set = nf(NativeFunction::from_copy_closure_with_captures(set_window_name, cap.clone()), ctx);
            descriptor = descriptor.set(set);
        }
        global.define_property_or_throw(js_string!(name), descriptor.build(), ctx)?;
    }
    Ok(())
}

fn window_parent(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(document_window_proxy(&cap.host).map_or_else(JsValue::null, |window| window.ancestor(false)))
}

fn window_top(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(document_window_proxy(&cap.host).map_or_else(JsValue::null, |window| window.ancestor(true)))
}

fn window_frame_element(_: &JsValue, _: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let Some((owner, node)) = document_window_proxy(&cap.host)
        .and_then(|window| window.embedding_element(ctx)) else {
        return Ok(JsValue::null());
    };
    // A wrapper obtained by this getter must use the embedding realm's prototypes.
    in_document_realm(&owner, ctx, |ctx| node_to_js(&owner, node, ctx))
}

fn window_length(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    Ok((child_document::window_count(&cap.host) as u32).into())
}

fn window_name(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    Ok(document_window_proxy(&cap.host).map_or_else(|| js_string!(), |window| window.name()).into())
}

fn set_window_name(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = args.get_or_undefined(0).to_string(ctx)?;
    if let Some(window) = document_window_proxy(&cap.host) {
        window.set_name(name);
    }
    Ok(JsValue::undefined())
}

fn replace_window_relationship(
    _: &JsValue, args: &[JsValue], (cap, name): &(Cap, &'static str), ctx: &mut Context,
) -> JsResult2<JsValue> {
    if let Some(global) = document_global(&cap.host) {
        global.create_data_property_or_throw(js_string!(*name), args.first().cloned().unwrap_or_default(), ctx)?;
    }
    Ok(JsValue::undefined())
}

fn loc_get_href(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(doc.url.as_deref().unwrap_or_default())))
}

fn loc_set_href(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    queue_location_load(args, cap, false, ctx)
}

fn loc_assign(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    loc_set_href(_t, args, cap, ctx)
}

fn loc_replace(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    queue_location_load(args, cap, true, ctx)
}

fn loc_reload(_t: &JsValue, _a: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    history_traverse(cap, 0, ctx)
}

fn allow_location_navigation(host: &DomHost, ctx: &mut Context) -> JsResult2<()> {
    let Some(source) = crate::caller_navigation_host(ctx) else {
        return Err(crate::window_proxy::security_error(ctx));
    };
    let target_origin = document_realm(host).and_then(|realm| realm.host_defined().get::<crate::Origin>().cloned());
    if document_global(&source).is_none()
        || document_global(host).is_none()
        || !crate::origin::caller_origin(ctx).zip(target_origin).is_some_and(|(source, target)| source.same_origin(&target))
        || !source.navigation_sandbox.get().permits(&source, host)
    {
        return Err(crate::window_proxy::security_error(ctx));
    }
    Ok(())
}

fn queue_location_load(args: &[JsValue], cap: &Cap, replace: bool, ctx: &mut Context) -> JsResult2<JsValue> {
    let url = arg_string(args, 0, ctx)?;
    allow_location_navigation(&cap.host, ctx)?;
    // a URL that cannot be parsed is an error, not a navigation
    let base = cap.host.doc.borrow().url.as_deref().and_then(|base| ::url::Url::parse(base).ok());
    if let Some(Err(error)) = base.map(|base| base.join(&url)) {
        if error != ::url::ParseError::RelativeUrlWithCannotBeABaseBase {
            return Err(crate::dom_exception::new_error("SyntaxError", "Invalid URL", ctx));
        }
    }
    *cap.host.navigated_to.borrow_mut() = Some(crate::NavigationRequest::Load {
        url, replace, initiator: crate::NavigationInitiator::capture(ctx),
    });
    Ok(JsValue::undefined())
}

fn history_go(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let delta = args.first().map(|value| value.to_i32(ctx)).transpose()?.unwrap_or(0);
    history_traverse(cap, delta, ctx)
}

fn history_traverse(cap: &Cap, delta: i32, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.host.child_history_length.get().is_some() {
        allow_location_navigation(&cap.host, ctx)?;
        *cap.host.navigated_to.borrow_mut() = Some(if delta == 0 {
            crate::NavigationRequest::Reload
        } else {
            crate::NavigationRequest::Traverse(delta)
        });
    }
    Ok(JsValue::undefined())
}

fn history_set_scroll_restoration(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.host.history_scroll_restoration.get().is_none() {
        return Ok(JsValue::undefined());
    }
    let mode = match arg_string(args, 0, ctx)?.as_str() {
        "auto" => crate::HistoryScrollRestoration::Auto,
        "manual" => crate::HistoryScrollRestoration::Manual,
        _ => return Err(JsNativeError::typ().with_message("Invalid history scroll restoration mode").into()),
    };
    allow_location_navigation(&cap.host, ctx)?;
    cap.host.history_scroll_restoration.set(Some(mode));
    cap.host.history_scroll_updates.borrow_mut().push((cap.host.child_history_index.get(), mode));
    Ok(JsValue::undefined())
}

fn history_push_state(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    history_edit(args, cap, ctx, false)
}

fn history_replace_state(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    history_edit(args, cap, ctx, true)
}

fn history_edit(args: &[JsValue], cap: &Cap, ctx: &mut Context, replace: bool) -> JsResult2<JsValue> {
    if cap.host.child_history_length.get().is_none() {
        return Ok(JsValue::undefined());
    }
    if args.len() < 2 {
        return Err(JsNativeError::typ().with_message("History state requires a value and title").into());
    }
    allow_location_navigation(&cap.host, ctx)?;
    let _ = args[1].to_string(ctx)?;
    let url = args.get(2).filter(|value| !value.is_null_or_undefined())
        .map(|value| value.to_string(ctx).map(|url| url.to_std_string_lossy())).transpose()?;
    let state = crate::HistoryState::serialize(&args[0], ctx)?;
    let cloned = state.deserialize(ctx)?;
    let url = {
        let mut doc = cap.host.doc.borrow_mut();
        let current = doc.url.as_deref().unwrap_or("about:blank");
        let candidate = url.as_deref().filter(|url| !url.is_empty()).map(|url| {
            let current = donnatella_net::Url::parse(current).ok()?;
            let base = donnatella_render::resolve_document_base(&doc, Some(&current));
            let candidate = donnatella_net::Url::parse_with_base(url, base.as_ref()).ok()?;
            let same_web_origin = !cap.host.opaque_child_history.get() && current.same_http_origin(&candidate)
                && current.username == candidate.username && current.password == candidate.password;
            let same_resource = {
                let mut current = current;
                let mut candidate = candidate.clone();
                current.fragment = None;
                candidate.fragment = None;
                current == candidate
            };
            (same_web_origin || same_resource).then_some(candidate.to_string())
        });
        let url = match candidate {
            None => current.to_owned(),
            Some(Some(url)) => url,
            Some(None) => {
                drop(doc);
                return Err(crate::history_state::named_error("SecurityError",
                    "The history URL cannot change this document's origin", ctx));
            }
        };
        doc.set_url_without_fragment_target(Some(url.clone()));
        url
    };
    if !replace {
        let index = cap.host.child_history_index.get() + 1;
        cap.host.child_history_index.set(index);
        cap.host.child_history_length.set(Some(index + 1));
    }
    *cap.host.child_history_state.borrow_mut() = cloned;
    let viewport_offset = cap.host.scroll_position(DOCUMENT_NODE);
    let scroll_restoration = cap.host.history_scroll_restoration.get();
    let element_scroll = if scroll_restoration.is_some() { cap.host.history_element_scroll() } else { Vec::new() };
    cap.host.history_edits.borrow_mut().push(crate::HistoryEdit {
        url, state, replace, viewport_offset, element_scroll, scroll_restoration,
    });
    Ok(JsValue::undefined())
}

fn doc_get_element_by_id(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let id = arg_string(args, 0, ctx)?;
    let node = cap.host.doc.borrow().get_element_by_id_in_tree(cap.document_node, &id);
    match node {
        Some(n) => node_to_js(&cap.host, n, ctx),
        None => Ok(JsValue::null()),
    }
}

fn doc_get_elements_by_tag_name_ns(this: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_get_elements_by_tag_name_ns(this, args, &ElCap::new(cap.host.clone(), cap.document_node), ctx)
}

fn doc_get_elements_by_tag_name(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    table::live_list(&ElCap::new(cap.host.clone(), cap.document_node), table::LiveList::TagName(name), ctx)
}

fn doc_get_elements_by_class_name(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let cls = arg_string(args, 0, ctx)?;
    table::class_collection(&ElCap::new(cap.host.clone(), cap.document_node), &cls, ctx)
}

fn doc_create_element(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = required_string(args, ctx)?;
    if !valid_element_local_name(&name) {
        return Err(crate::dom_exception::new_error("InvalidCharacterError", "Invalid element name", ctx));
    }
    let mut doc = cap.host.doc.borrow_mut();
    let n = if doc.is_xml {
        let namespace = if doc.content_type == Some("application/xhtml+xml") {
            Namespace::Html
        } else {
            Namespace::Other(String::new())
        };
        doc.create_element(&name, namespace)
    } else {
        doc.create_element(&name.to_ascii_lowercase(), Namespace::Html)
    };
    drop(doc);
    set_node_owner_document_depth(&cap.host, n, cap.template_depth);
    cap.host.mark_dirty();
    node_to_js(&cap.host, n, ctx)
}

fn doc_adopt_node(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let child = args.first().and_then(|arg| node_location(arg, ctx))
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a Node"))?;
    if child.host.doc.borrow().is_document_node(child.node) {
        return Err(crate::dom_exception::new_error("NotSupportedError", "A document cannot be adopted", ctx));
    }
    if child.host.doc.borrow().shadow_host(child.node).is_some() {
        return Err(crate::dom_exception::new_error("HierarchyRequestError", "A ShadowRoot cannot be adopted directly", ctx));
    }
    let adopted = adopt_subtree(&cap.host, child, ctx)?;
    clear_subtree_owner_document_depths(&cap.host, adopted);
    set_node_owner_document_depth(&cap.host, adopted, cap.template_depth);
    schedule_dom_updates(&cap.host, ctx);
    Ok(args[0].clone())
}

fn doc_import_node(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let object = args.first().and_then(JsValue::as_object)
        .ok_or_else(|| JsNativeError::typ().with_message("importNode requires a Node"))?;
    if object.is::<DocumentData>() {
                return Err(crate::dom_exception::new_error("NotSupportedError", "Cannot import a Document", ctx));
    }
    let source = element_cap(&args[0], ctx)
        .ok_or_else(|| JsNativeError::typ().with_message("importNode requires a Node"))?;
    let source_identity = source.identity.clone();
    let deep = match args.get(1) {
        None => false,
        Some(value) if value.is_undefined() => false,
        Some(value) if value.is_null() => true,
        Some(value) if value.is_object() => {
            let options = value.as_object().expect("object options");
            if !options.get(js_string!("customElementRegistry"), ctx)?.is_undefined() {
                return Err(JsNativeError::typ().with_message("Custom element registries are not supported").into());
            }
            !options.get(js_string!("selfOnly"), ctx)?.to_boolean()
        }
        Some(value) => value.to_boolean(),
    };
    let source = source_identity.location();
    let source_host = source.host;
    let source_node = source.node;
    if source_host.doc.borrow().shadow_host(source_node).is_some() {
        return Err(crate::dom_exception::new_error("NotSupportedError", "A ShadowRoot cannot be imported directly", ctx));
    }
    let node = if Rc::ptr_eq(&source_host, &cap.host) {
        cap.host.doc.borrow_mut().clone_node(source_node, deep)
    } else {
        let source_doc = source_host.doc.borrow();
        cap.host.doc.borrow_mut().import_node(&source_doc, source_node, deep)
    };
    cap.host.mark_dirty();
    node_to_js(&cap.host, node, ctx)
}

fn invalid_namespace_name_char(c: char) -> bool {
    matches!(c, '\0' | '\t' | '\n' | '\x0c' | '\r' | ' ' | '/' | '>')
}
fn valid_element_local_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => chars.all(|c| !invalid_namespace_name_char(c)),
        Some(c) if c == ':' || c == '_' || !c.is_ascii() => chars.all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_') || !c.is_ascii()
        }),
        _ => false,
    }
}
fn namespace_exception(ctx: &mut Context, name: &str) -> JsError {
    crate::dom_exception::new_error(name, "Invalid qualified name or namespace", ctx)
}
fn nullable_namespace(value: &JsValue, ctx: &mut Context) -> JsResult2<String> {
    if value.is_null_or_undefined() {
        Ok(String::new())
    } else {
        Ok(value.to_string(ctx)?.to_std_string_escaped())
    }
}

fn parse_namespace_name<'a>(
    namespace: String, name: &'a str, ctx: &mut Context,
) -> JsResult2<(&'a str, Namespace, Option<String>)> {
    let (prefix, local) = match name.split_once(':') {
        Some((p, l)) if !p.is_empty() && !p.chars().any(invalid_namespace_name_char) => (Some(p.to_string()), l),
        Some(_) => return Err(namespace_exception(ctx, "InvalidCharacterError")),
        None => (None, name),
    };
    if !valid_element_local_name(local) { return Err(namespace_exception(ctx, "InvalidCharacterError")); }
    let xml = "http://www.w3.org/XML/1998/namespace";
    let xmlns = "http://www.w3.org/2000/xmlns/";
    if (prefix.is_some() && namespace.is_empty()) ||
        (prefix.as_deref() == Some("xml") && namespace != xml) ||
        ((name == "xmlns" || prefix.as_deref() == Some("xmlns")) != (namespace == xmlns)) {
        return Err(namespace_exception(ctx, "NamespaceError"));
    }
    let ns = match namespace.as_str() {
        "http://www.w3.org/1999/xhtml" => Namespace::Html,
        "http://www.w3.org/2000/svg" => Namespace::Svg,
        "http://www.w3.org/1998/Math/MathML" => Namespace::MathMl,
        "http://www.w3.org/XML/1998/namespace" => Namespace::Xml,
        "http://www.w3.org/2000/xmlns/" => Namespace::Xmlns,
        "http://www.w3.org/1999/xlink" => Namespace::Xlink,
        _ => Namespace::Other(namespace),
    };
    Ok((local, ns, prefix))
}

fn doc_create_element_ns(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let [namespace, name, ..] = args else {
        return Err(JsNativeError::typ().with_message("Two arguments required").into());
    };
    let namespace = nullable_namespace(namespace, ctx)?;
    let name = name.to_string(ctx)?.to_std_string_escaped();
    let (local, ns, prefix) = parse_namespace_name(namespace, &name, ctx)?;
    let node = cap.host.doc.borrow_mut().create_element_with_prefix(local, ns, prefix);
    set_node_owner_document_depth(&cap.host, node, cap.template_depth);
    cap.host.mark_dirty();
    node_to_js(&cap.host, node, ctx)
}

fn text_ctor(new_target: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let constructor = new_target.as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Text requires new"))?;
    let text = args.first().filter(|value| !value.is_undefined())
        .map(|value| value.to_string(ctx)).transpose()?
        .map_or_else(String::new, |value| value.to_std_string_lossy());
    let node = cap.host.doc.borrow_mut().create_text(&text);
    let object = element_obj(&cap.host, node, ctx)?;
    if let Some(prototype) = constructor.get(js_string!("prototype"), ctx)?.as_object() {
        object.set_prototype(Some(prototype));
    }
    Ok(object.into())
}

fn comment_ctor(new_target: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let constructor = new_target.as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("Comment requires new"))?;
    let data = args.first().filter(|value| !value.is_undefined())
        .map(|value| value.to_string(ctx)).transpose()?
        .map_or_else(String::new, |value| value.to_std_string_lossy());
    let node = cap.host.doc.borrow_mut().create_comment(&data);
    let object = element_obj(&cap.host, node, ctx)?;
    if let Some(prototype) = constructor.get(js_string!("prototype"), ctx)?.as_object() {
        object.set_prototype(Some(prototype));
    }
    Ok(object.into())
}

fn doc_create_text_node(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let text = arg_string(args, 0, ctx)?;
    let n = cap.host.doc.borrow_mut().create_text(&text);
    set_node_owner_document_depth(&cap.host, n, cap.template_depth);
    cap.host.mark_dirty();
    node_to_js(&cap.host, n, ctx)
}

fn markup_document(this: &JsValue) -> JsResult2<Rc<DomHost>> {
    this.as_object()
        .and_then(|object| {
            object
                .downcast_ref::<DocumentData>()
                .map(|data| data.cap.host.clone())
        })
        .ok_or_else(|| {
            JsNativeError::typ()
                .with_message("Expected a Document")
                .into()
        })
}

fn require_html_for_markup(host: &DomHost, ctx: &mut Context) -> JsResult2<()> {
    if host.doc.borrow().is_xml {
        return Err(crate::dom_exception::new_error(
            "InvalidStateError",
            "Requires an HTML document",
            ctx,
        ));
    }
    Ok(())
}

fn open_document_markup(host: &Rc<DomHost>, ctx: &mut Context) -> JsResult2<()> {
    let target_origin =
        document_realm(host).and_then(|realm| realm.host_defined().get::<crate::Origin>().cloned());
    if !crate::origin::caller_origin(ctx)
        .zip(target_origin)
        .is_some_and(|(source, target)| source.same_origin(&target))
    {
        return Err(crate::window_proxy::security_error(ctx));
    }
    crate::script::open_input_stream(host, crate::caller_navigation_host(ctx).as_ref(), ctx)
}

fn doc_open(this: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let host = markup_document(this)?;
    if cap.template_depth != 0 {
        return if args.len() < 3 {
            Ok(this.clone())
        } else {
            Err(crate::dom_exception::new_error("InvalidAccessError", "The document has no active window", ctx))
        };
    }
    if args.len() >= 3 {
        // Window creation has the same refusal behavior as window.open().
        let url = arg_string(args, 0, ctx)?;
        for arg in &args[1..3] {
            arg.to_string(ctx)?;
        }
        if document_global(&host).is_none() {
            return Err(crate::dom_exception::new_error(
                "InvalidAccessError",
                "The document has no active window",
                ctx,
            ));
        }
        if !url.is_empty() {
            let doc = host.doc.borrow();
            let base = doc
                .url
                .as_deref()
                .and_then(|url| donnatella_net::Url::parse(url).ok());
            let base = donnatella_render::resolve_document_base(&doc, base.as_ref());
            if donnatella_net::Url::parse_with_base(&url, base.as_ref()).is_err() {
                return Err(crate::dom_exception::new_error(
                    "SyntaxError",
                    "Invalid URL",
                    ctx,
                ));
            }
        }
        return Ok(JsValue::null());
    }
    for arg in args.iter().filter(|arg| !arg.is_undefined()) {
        arg.to_string(ctx)?;
    }
    require_html_for_markup(&host, ctx)?;
    open_document_markup(&host, ctx)?;
    if !Rc::ptr_eq(&host, &cap.host) {
        finish_dom_operation(&host, ctx);
    }
    Ok(this.clone())
}

fn doc_close(
    this: &JsValue,
    _args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(JsValue::undefined());
    }
    let host = markup_document(this)?;
    require_html_for_markup(&host, ctx)?;
    crate::script::close_input_stream(&host, ctx)?;
    if !Rc::ptr_eq(&host, &cap.host) {
        finish_dom_operation(&host, ctx);
    }
    Ok(JsValue::undefined())
}

fn doc_write(this: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(JsValue::undefined());
    }
    let host = markup_document(this)?;
    let result = write_html(&host, args, false, ctx);
    if !Rc::ptr_eq(&host, &cap.host) {
        finish_dom_operation(&host, ctx);
    }
    result
}

fn doc_writeln(
    this: &JsValue,
    args: &[JsValue],
    cap: &Cap,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(JsValue::undefined());
    }
    let host = markup_document(this)?;
    let result = write_html(&host, args, true, ctx);
    if !Rc::ptr_eq(&host, &cap.host) {
        finish_dom_operation(&host, ctx);
    }
    result
}

fn write_html(
    host: &Rc<DomHost>,
    args: &[JsValue],
    newline: bool,
    ctx: &mut Context,
) -> JsResult2<JsValue> {
    // Convert before borrowing the document: a value's toString can run script.
    // Join UTF-16 code units before decoding, since a pair can span arguments.
    let mut markup = Vec::new();
    for arg in args {
        let value = crate::trusted_types::convert_string(host, arg, "TrustedHTML", "Document write", ctx)?;
        markup.extend(value.as_str().iter());
    }
    if newline {
        markup.push(u16::from(b'\n'));
    }
    require_html_for_markup(host, ctx)?;
    let markup = String::from_utf16_lossy(&markup);
    if !crate::script::write_markup(host, &markup, |ctx| open_document_markup(host, ctx), ctx)?
        && !markup.is_empty()
    {
        let mut doc = host.doc.borrow_mut();
        if let Some(body) = doc.body().filter(|&node| doc.is_html_element(node, "body")) {
            donnatella_html::parse_fragment_into(&mut doc, body, "body", &markup);
            host.mark_dirty();
        }
    }
    Ok(JsValue::undefined())
}

fn doc_add_event_listener(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    add_event_listener(args, cap, ctx, false)
}

fn window_add_event_listener(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    add_event_listener(args, cap, ctx, true)
}

fn listener_target(window: bool, document_node: NodeId) -> NodeId {
    if window { crate::hashchange::WINDOW_TARGET } else { document_node }
}

fn add_event_listener(args: &[JsValue], cap: &Cap, ctx: &mut Context, window: bool) -> JsResult2<JsValue> {
    let ty = arg_string(args, 0, ctx)?;
    if let Some(f) = args.get(1) {
        register_listener(&cap.host, listener_target(window, cap.document_node), &ty, f, args.get(2), ctx)?;
    }
    Ok(JsValue::undefined())
}

fn doc_get_body(_t: &JsValue, _a: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let body = doc.document_element_in(cap.document_node).and_then(|html| {
        doc.children(html).iter().copied().find(|&child|
            doc.is_html_element(child, "body") || doc.is_html_element(child, "frameset"))
    });
    match body {
        Some(b) => node_to_js(&cap.host, b, ctx),
        None => Ok(JsValue::null()),
    }
}

fn document_child_argument(args: &[JsValue], ctx: &mut Context) -> JsResult2<NodeLocation> {
    let object = args.first().and_then(JsValue::as_object)
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a Node"))?;
    if object.is::<DocumentData>() {
        return Err(crate::dom_exception::new_error("HierarchyRequestError", "A document cannot be a child", ctx));
    }
    let node = element_cap(&args[0], ctx)
        .ok_or_else(|| JsNativeError::typ().with_message("Expected a Node"))?;
    Ok(node.identity.location())
}

fn doc_append_child(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    insert_node(args, &ElCap::new(cap.host.clone(), cap.document_node), None, ctx)
}

fn doc_insert_before(this: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_insert_before(this, args, &ElCap::new(cap.host.clone(), cap.document_node), ctx)
}

fn doc_remove_child(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    if args.first().and_then(JsValue::as_object).is_some_and(|object| object.is::<DocumentData>()) {
        return Err(crate::dom_exception::new_error("NotFoundError", "A document cannot be a child", ctx));
    }
    let child = document_child_argument(args, ctx)?;
    if !Rc::ptr_eq(&child.host, &cap.host) || cap.host.doc.borrow().parent(child.node) != Some(cap.document_node) {
        return Err(crate::dom_exception::new_error("NotFoundError", "The node is not a child of the document", ctx));
    }
    let owner_depth = cap.template_depth;
    clear_subtree_owner_document_depths(&cap.host, child.node);
    let mut doc = cap.host.doc.borrow_mut();
    doc.detach(child.node);
    drop(doc);
    set_node_owner_document_depth(&cap.host, child.node, owner_depth);
    cap.host.mark_dirty();
    Ok(args[0].clone())
}

fn doc_set_body(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let replacement = match args.first().filter(|value| !value.is_null_or_undefined()) {
        Some(value) => Some(element_cap(value, ctx)
            .filter(|location| location.host.doc.borrow().element_namespace(location.node) == Some(&Namespace::Html))
            .ok_or_else(|| JsNativeError::typ().with_message("document.body requires an HTMLElement"))?),
        None => None,
    };
    let Some(replacement) = replacement.filter(|location| {
        let doc = location.host.doc.borrow();
        doc.is_html_element(location.node, "body") || doc.is_html_element(location.node, "frameset")
    }) else {
        return Err(crate::dom_exception::new_error("HierarchyRequestError", "Expected a body or frameset", ctx));
    };
    let (root, old) = {
        let doc = cap.host.doc.borrow();
        let Some(root) = doc.document_element_in(cap.document_node) else {
            return Err(crate::dom_exception::new_error("HierarchyRequestError", "The document has no root element", ctx));
        };
        if Rc::ptr_eq(&replacement.host, &cap.host) && doc.is_shadow_including_descendant(root, replacement.node) {
            return Err(crate::dom_exception::new_error("HierarchyRequestError", "Cannot use an ancestor as the body", ctx));
        }
        let old = doc.children(root).iter().copied().find(|&child|
            doc.is_html_element(child, "body") || doc.is_html_element(child, "frameset"));
        (root, old)
    };
    let replacement = if Rc::ptr_eq(&replacement.host, &cap.host) {
        replacement.node
    } else {
        adopt_subtree(&cap.host, replacement.identity.location(), ctx)?
    };
    let mut doc = cap.host.doc.borrow_mut();
    if old == Some(replacement) {
        return Ok(JsValue::undefined());
    }
    doc.insert_before(root, replacement, old);
    if let Some(old) = old {
        doc.detach(old);
    }
    cap.host.observe_refresh_subtrees(&doc, &[replacement]);
    drop(doc);
    cap.host.mark_dirty();
    if cap.template_depth == 0 {
        crate::script::inserted(&cap.host, &[replacement], ctx)?;
    }
    Ok(JsValue::undefined())
}

fn doc_get_svg_root(_: &JsValue, _: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let node = {
        let doc = cap.host.doc.borrow();
        doc.document_element_in(cap.document_node).filter(|&root| {
            doc.element_namespace(root) == Some(&Namespace::Svg) && doc.element_name(root) == Some("svg")
        })
    };
    node.map_or(Ok(JsValue::null()), |node| node_to_js(&cap.host, node, ctx))
}

fn doc_get_document_element(_t: &JsValue, _a: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    match cap.host.doc.borrow().document_element_in(cap.document_node) {
        Some(b) => node_to_js(&cap.host, b, ctx),
        None => Ok(JsValue::null()),
    }
}

fn doc_get_doctype(_: &JsValue, _: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    match doc.children(cap.document_node).iter().copied().find(|&node| matches!(doc.kind(node), NodeKind::Doctype { .. })) {
        Some(doctype) => node_to_js(&cap.host, doctype, ctx),
        None => Ok(JsValue::null()),
    }
}

fn doc_get_title(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsString::from(cap.host.doc.borrow().document_title_in(cap.document_node)).into())
}

fn doc_set_title(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let title = arg_string(args, 0, ctx)?;
    if cap.host.doc.borrow_mut().set_document_title_in(cap.document_node, &title) {
        cap.host.mark_dirty();
    }
    Ok(JsValue::undefined())
}

fn doc_get_compat_mode(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(js_string!("CSS1Compat").into());
    }
    let quirks = cap.host.doc.borrow().quirks_mode == donnatella_dom::QuirksMode::Quirks;
    Ok(js_string!(if quirks { "BackCompat" } else { "CSS1Compat" }).into())
}

fn doc_get_url(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(js_string!("about:blank").into());
    }
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(doc.url.as_deref().unwrap_or("about:blank"))))
}

fn doc_get_content_type(_: &JsValue, _: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let content_type = doc.content_type.unwrap_or(if doc.is_xml { "application/xml" } else { "text/html" });
    Ok(js_string!(content_type).into())
}

// ---- document-level additions ----------------------------------------------

fn doc_get_elements_by_name(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    let nodes = cap
        .host
        .doc
        .borrow()
        .get_elements_by_tag_name_in_tree(cap.document_node, "*")
        .into_iter()
        .filter(|&n| cap.host.doc.borrow().get_attribute(n, "name") == Some(name.as_str()))
        .collect::<Vec<_>>();
    let arr = JsArray::from_iter(
        nodes
            .into_iter()
            .map(|n| node_to_js(&cap.host, n, ctx))
            .collect::<Result<Vec<_>, _>>()?,
        ctx,
    );
    Ok(JsValue::from(arr))
}

fn doc_create_processing_instruction(
    _: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context,
) -> JsResult2<JsValue> {
    let [target, data, ..] = args else {
        return Err(JsNativeError::typ().with_message("createProcessingInstruction requires two arguments").into());
    };
    let target = target.to_string(ctx)?.to_std_string_escaped();
    let data = data.to_string(ctx)?.to_std_string_escaped();
    if !donnatella_xml::is_xml_name(&target) || data.contains("?>") {
        return Err(crate::dom_exception::new_error("InvalidCharacterError", "Invalid processing instruction", ctx));
    }
    let node = cap.host.doc.borrow_mut().create_processing_instruction(&target, &data);
    node_to_js(&cap.host, node, ctx)
}

fn doc_create_cdata(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let text = required_string(args, ctx)?;
    let mut doc = cap.host.doc.borrow_mut();
    if !doc.is_xml {
        return Err(crate::dom_exception::new_error("NotSupportedError", "CDATA sections require an XML document", ctx));
    }
    if text.contains("]]>") {
        return Err(crate::dom_exception::new_error("InvalidCharacterError", "CDATA cannot contain its closing delimiter", ctx));
    }
    let node = doc.create_cdata(&text);
    drop(doc);
    node_to_js(&cap.host, node, ctx)
}

fn doc_create_comment(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let data = arg_string(args, 0, ctx)?;
    let n = cap.host.doc.borrow_mut().create_comment(&data);
    set_node_owner_document_depth(&cap.host, n, cap.template_depth);
    cap.host.mark_dirty();
    node_to_js(&cap.host, n, ctx)
}

fn doc_create_document_fragment(_t: &JsValue, _a: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let n = cap.host.doc.borrow_mut().create_document_fragment();
    set_node_owner_document_depth(&cap.host, n, cap.template_depth);
    cap.host.mark_dirty();
    node_to_js(&cap.host, n, ctx)
}

fn doc_query_selector(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let sel = selector_arg(args, ctx)?;
    let found = select_first(&cap.host.doc.borrow(), cap.document_node, &sel, cap.host.focused.get());
    match found {
        Some(n) => node_to_js(&cap.host, n, ctx),
        None => Ok(JsValue::null()),
    }
}

fn doc_query_selector_all(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let sel = selector_arg(args, ctx)?;
    let nodes = {
        let doc = cap.host.doc.borrow();
        select(&doc, cap.document_node, &sel, cap.host.focused.get())
    };
    let items = nodes
        .into_iter()
        .map(|n| node_to_js(&cap.host, n, ctx))
        .collect::<Result<Vec<_>, _>>()?;
    table::node_list(items, ctx)
}

fn doc_remove_event_listener(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    remove_event_listener(args, cap, ctx, false)
}

fn window_remove_event_listener(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    remove_event_listener(args, cap, ctx, true)
}

fn remove_event_listener(args: &[JsValue], cap: &Cap, ctx: &mut Context, window: bool) -> JsResult2<JsValue> {
    let ty = arg_string(args, 0, ctx)?;
    if let Some(f) = args.get(1) {
        cap.host.remove_listener(listener_target(window, cap.document_node), &ty, f, listener_capture(args.get(2), ctx)?);
    }
    Ok(JsValue::undefined())
}

fn doc_dispatch_event(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    dispatch_event_impl(args, cap, ctx, false)
}

/// `window.dispatchEvent`: same as the document's, but the event target is
/// the window global. (Detected by registration site rather than the `this`
/// value: boa passes `undefined` as the receiver for these native globals.)
fn window_dispatch_event(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    dispatch_event_impl(args, cap, ctx, true)
}

fn dispatch_event_impl(args: &[JsValue], cap: &Cap, ctx: &mut Context, window: bool) -> JsResult2<JsValue> {
    if let Some(event) = args.first().and_then(JsValue::as_object) {
        return Ok(JsValue::from(crate::dispatch_event_object(ctx, &cap.host, cap.document_node, &event, window)?));
    }
    let ty = arg_string(args, 0, ctx)?;
    crate::dispatch_event(ctx, &cap.host, cap.document_node, &ty)?;
    Ok(JsValue::from(true))
}

/// `createEvent`: an event of the named interface that must be given a type
/// with `initEvent` before it can be dispatched.
fn doc_create_event(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let wanted = required_string(args, ctx)?.to_ascii_lowercase();
    let interface = match wanted.as_str() {
        "event" | "events" | "htmlevents" | "svgevents" => "Event",
        "customevent" => "CustomEvent",
        "uievent" | "uievents" => "UIEvent",
        "mouseevent" | "mouseevents" => "MouseEvent",
        "keyboardevent" => "KeyboardEvent",
        "focusevent" => "FocusEvent",
        "compositionevent" => "CompositionEvent",
        "beforeunloadevent" => "BeforeUnloadEvent",
        "devicemotionevent" => "DeviceMotionEvent",
        "deviceorientationevent" => "DeviceOrientationEvent",
        "dragevent" => "DragEvent",
        "hashchangeevent" => "HashChangeEvent",
        "messageevent" => "MessageEvent",
        "storageevent" => "StorageEvent",
        "textevent" => "TextEvent",
        "touchevent" => "TouchEvent",
        _ => return Err(crate::dom_exception::new_error("NotSupportedError", "Unsupported event interface", ctx)),
    };
    let event = build_event_object(ctx, cap, interface == "CustomEvent", "", false, false, false, JsValue::null())?;
    let object = event.as_object().expect("event object");
    let prototype = ctx.global_object().get(JsString::from(interface), ctx)?.as_object()
        .map(|constructor| constructor.get(js_string!("prototype"), ctx)).transpose()?
        .and_then(|prototype| prototype.as_object());
    if let Some(prototype) = prototype {
        object.set_prototype(Some(prototype));
    }
    crate::events::mark_uninitialized(ctx, &object, true)?;
    Ok(event)
}

fn doc_get_active_element(_t: &JsValue, _a: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    match crate::focus::active_element(&cap.host, cap.document_node) {
        Some(node) => node_to_js(&cap.host, node, ctx),
        None => Ok(JsValue::null()),
    }
}

fn doc_has_focus(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok((cap.template_depth == 0 && cap.host.has_browsing_context.get()).into())
}

fn el_focus(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    crate::focus::focus_element(&cap.host, cap.node, ctx)?;
    Ok(JsValue::undefined())
}

fn el_blur(_t: &JsValue, _a: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let root = cap.host.doc.borrow().tree_root(cap.node);
    if crate::focus::active_element(&cap.host, root) == Some(cap.node) {
        crate::focus::change_focus(&cap.host, None, ctx)?;
    }
    Ok(JsValue::undefined())
}

fn doc_get_head(_t: &JsValue, _a: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    let head = doc.document_element_in(cap.document_node).and_then(|html| {
        doc.children(html).iter().copied().find(|&child| doc.is_html_element(child, "head"))
    });
    match head {
        Some(h) => node_to_js(&cap.host, h, ctx),
        None => Ok(JsValue::null()),
    }
}

fn doc_get_node_type(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(node_type_of(&doc, cap.document_node)))
}

fn doc_get_node_name(_t: &JsValue, _a: &[JsValue], _cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(JsString::from("#document")))
}

fn doc_get_ready_state(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(js_string!("complete").into());
    }
    Ok(JsString::from(cap.host.ready_state.get().as_str()).into())
}

fn doc_get_cookie(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(JsValue::from(JsString::from("")));
    }
    let url = cap.host.doc.borrow().url.clone().unwrap_or_default();
    let s = match &cap.host.store {
        Some(s) => s.document_cookie_get(&url),
        None => String::new(),
    };
    Ok(JsValue::from(JsString::from(s)))
}

fn doc_set_cookie(_t: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let value = arg_string(args, 0, ctx)?;
    if cap.template_depth != 0 {
        return Ok(JsValue::undefined());
    }
    if let Some(store) = &cap.host.store {
        let url = cap.host.doc.borrow().url.clone().unwrap_or_default();
        store.document_cookie_set(&url, &value);
    }
    Ok(JsValue::undefined())
}

// ---- Web Storage (localStorage / sessionStorage) --------------------------

type StorageCap = (Cap, bool); // (host capture, is_session)

fn storage_origin(cap: &Cap) -> String {
    let doc = cap.host.doc.borrow();
    doc.url
        .as_deref()
        .map(donnatella_storage::origin_of)
        .unwrap_or_else(|| "null".to_string())
}

fn storage_get(_t: &JsValue, args: &[JsValue], caps: &StorageCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let (cap, session) = caps;
    let key = arg_string(args, 0, ctx)?;
    let Some(store) = &cap.host.store else { return Ok(JsValue::null()) };
    let origin = storage_origin(cap);
    let v = if *session {
        store.session_get(&origin, &key)
    } else {
        store.local_get(&origin, &key)
    };
    Ok(match v {
        Some(v) => JsValue::from(JsString::from(v)),
        None => JsValue::null(),
    })
}

fn storage_set(_t: &JsValue, args: &[JsValue], caps: &StorageCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let (cap, session) = caps;
    let key = arg_string(args, 0, ctx)?;
    let value = arg_string(args, 1, ctx)?;
    if let Some(store) = &cap.host.store {
        let origin = storage_origin(cap);
        if *session {
            store.session_set(&origin, &key, &value);
        } else {
            store.local_set(&origin, &key, &value);
        }
    }
    Ok(JsValue::undefined())
}

fn storage_remove(_t: &JsValue, args: &[JsValue], caps: &StorageCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let (cap, session) = caps;
    let key = arg_string(args, 0, ctx)?;
    if let Some(store) = &cap.host.store {
        let origin = storage_origin(cap);
        if *session {
            store.session_remove(&origin, &key);
        } else {
            store.local_remove(&origin, &key);
        }
    }
    Ok(JsValue::undefined())
}

fn storage_clear(_t: &JsValue, _a: &[JsValue], caps: &StorageCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let (cap, session) = caps;
    if let Some(store) = &cap.host.store {
        let origin = storage_origin(cap);
        if *session {
            store.session_clear(&origin);
        } else {
            store.local_clear(&origin);
        }
    }
    Ok(JsValue::undefined())
}

fn storage_key(_t: &JsValue, args: &[JsValue], caps: &StorageCap, ctx: &mut Context) -> JsResult2<JsValue> {
    let (cap, session) = caps;
    let idx = args
        .get(0)
        .and_then(|v| v.to_number(ctx).ok())
        .unwrap_or(0.0) as i64;
    let Some(store) = &cap.host.store else { return Ok(JsValue::null()) };
    let origin = storage_origin(cap);
    let k = if *session {
        if idx < 0 {
            None
        } else {
            store.session_key(&origin, idx as usize)
        }
    } else if idx < 0 {
        None
    } else {
        store.local_key(&origin, idx as usize)
    };
    Ok(match k {
        Some(k) => JsValue::from(JsString::from(k)),
        None => JsValue::null(),
    })
}

fn storage_length(_t: &JsValue, _a: &[JsValue], caps: &StorageCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let (cap, session) = caps;
    let Some(store) = &cap.host.store else { return Ok(JsValue::from(0)) };
    let origin = storage_origin(cap);
    let n = if *session {
        store.session_len(&origin)
    } else {
        store.local_len(&origin)
    };
    Ok(JsValue::from(n as i64))
}

/// Build a Storage object (`localStorage` when `session == false`) with
/// getItem/setItem/removeItem/clear/key methods and a `length` accessor.
fn make_storage_object(cap: &Cap, session: bool, ctx: &mut Context) -> JsResult2<JsObject> {
    let obj = JsObject::with_null_proto();
    let caps: StorageCap = (cap.clone(), session);
    for (name, f) in [
        ("getItem", storage_get as fn(&JsValue, &[JsValue], &StorageCap, &mut Context) -> JsResult2<JsValue>),
        ("setItem", storage_set),
        ("removeItem", storage_remove),
        ("clear", storage_clear),
        ("key", storage_key),
    ] {
        obj.create_data_property_or_throw(
            js_string!(name),
            nf(NativeFunction::from_copy_closure_with_captures(f, caps.clone()), ctx),
            ctx,
        )?;
    }
    obj.define_property_or_throw(
        js_string!("length"),
        PropertyDescriptor::builder()
            .get(nf(
                NativeFunction::from_copy_closure_with_captures(storage_length, caps),
                ctx,
            ))
            .enumerable(true)
            .configurable(true)
            .build(),
        ctx,
    )?;
    Ok(obj)
}

fn doc_get_domain(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(JsValue::from(JsString::from("")));
    }
    let doc = cap.host.doc.borrow();
    let host = doc
        .url
        .as_deref()
        .and_then(|u| donnatella_net::Url::parse(u).ok())
        .map(|u| u.host_str().to_string())
        .unwrap_or_default();
    Ok(JsValue::from(JsString::from(host)))
}

fn doc_get_referrer(_t: &JsValue, _a: &[JsValue], _cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsValue::from(JsString::default()))
}

fn doc_get_charset(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    Ok(JsString::from(cap.host.doc.borrow().character_encoding).into())
}

fn doc_get_default_view(_t: &JsValue, _a: &[JsValue], cap: &Cap, _: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(JsValue::null());
    }
    Ok(document_window(&cap.host).map_or_else(JsValue::null, Into::into))
}

fn doc_get_location(_t: &JsValue, _a: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(JsValue::null());
    }
    document_global(&cap.host).map_or_else(|| Ok(JsValue::null()), |global| global.get(js_string!("location"), ctx))
}

fn doc_get_current_script(_t: &JsValue, _a: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    if cap.template_depth != 0 {
        return Ok(JsValue::null());
    }
    let script = cap.host.current_script.borrow().clone();
    let Some(script) = script else { return Ok(JsValue::null()) };
    let location = script.location();
    node_to_js(&location.host, location.node, ctx)
}

fn doc_get_forms(_: &JsValue, _: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    table::document_forms(&cap.host, ctx)
}

// ---- location parts ----------------------------------------------------------

fn loc_part(cap: &Cap, f: impl Fn(&donnatella_net::Url) -> String) -> String {
    let doc = cap.host.doc.borrow();
    doc.url
        .as_deref()
        .and_then(|u| donnatella_net::Url::parse(u).ok())
        .map(|u| f(&u))
        .unwrap_or_default()
}

fn loc_get_search(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let q = loc_part(cap, |u| u.query.as_deref().map(|q| format!("?{}", q)).unwrap_or_default());
    Ok(JsValue::from(JsString::from(q)))
}

fn loc_get_hash(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let fr = loc_part(cap, |u| u.fragment.as_deref().filter(|f| !f.is_empty()).map(|f| format!("#{}", f)).unwrap_or_default());
    Ok(JsValue::from(JsString::from(fr)))
}

fn loc_set_hash(_: &JsValue, args: &[JsValue], cap: &Cap, ctx: &mut Context) -> JsResult2<JsValue> {
    let undefined = JsValue::undefined();
    let value = args.first().unwrap_or(&undefined).to_string(ctx)?.to_std_string_lossy();
    allow_location_navigation(&cap.host, ctx)?;
    let raw = value.strip_prefix('#').unwrap_or(&value);
    let mut fragment = String::new();
    for byte in raw.bytes() {
        match byte {
            b'\t' | b'\n' | b'\r' => {}
            0..=32 | 127..=255 | b'"' | b'<' | b'>' | b'`' => {
                use std::fmt::Write;
                let _ = write!(fragment, "%{byte:02X}");
            }
            _ => fragment.push(char::from(byte)),
        }
    }

    let initiator = crate::NavigationInitiator::capture(ctx);
    let mut doc = cap.host.doc.borrow_mut();
    let Some(mut address) = doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok()) else {
        return Ok(JsValue::undefined());
    };
    if address.fragment.as_deref().unwrap_or("") != fragment {
        address.fragment = Some(fragment);
        let url = address.to_string();
        // Script can read the new hash and query :target before returning to
        // the event loop. The browser records history and handles scrolling.
        doc.set_url(Some(url.clone()));
        drop(doc);
        *cap.host.navigated_to.borrow_mut() = Some(crate::NavigationRequest::Load { url: url.clone(), replace: false, initiator });
        cap.host.scripted_fragment_reveal.set(Some(url.clone()));
        cap.host.mark_dirty();
        let revealed = crate::scroll::reveal_fragment_ancestors(&cap.host, &url, ctx)?;
        if let Some(target) = revealed {
            // A callback in the next animation frame can run before the
            // frontend presents the same-document navigation.
            cap.host.scroll_into_view(target, [crate::scroll::Alignment::Nearest, crate::scroll::Alignment::Start], false);
        }
    }
    Ok(JsValue::undefined())
}

fn loc_get_pathname(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let p = loc_part(cap, |u| u.path.clone());
    Ok(JsValue::from(JsString::from(p)))
}

fn loc_get_host(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let h = loc_part(cap, |u| u.authority().to_string());
    Ok(JsValue::from(JsString::from(h)))
}

fn loc_get_hostname(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let h = loc_part(cap, |u| u.host_str().to_string());
    Ok(JsValue::from(JsString::from(h)))
}

fn loc_get_port(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    // empty for the scheme's default port, which parsing drops
    let p = loc_part(cap, |u| u.port.map(|p| p.to_string()).unwrap_or_default());
    Ok(JsValue::from(JsString::from(p)))
}

fn loc_get_protocol(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let p = loc_part(cap, |u| format!("{}:", u.scheme()));
    Ok(JsValue::from(JsString::from(p)))
}

fn loc_get_origin(_t: &JsValue, _a: &[JsValue], cap: &Cap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let o = loc_part(cap, |u| match (u.scheme(), u.port) {
        ("http" | "https", Some(port)) => format!("{}://{}:{port}", u.scheme(), u.host_str()),
        ("http" | "https", None) => format!("{}://{}", u.scheme(), u.host_str()),
        _ => "null".to_string(),
    });
    Ok(JsValue::from(JsString::from(o)))
}

/// A snapshot of the element's attributes as an array of name/value objects.
/// The attributes of an element as `[namespace, prefix, localName, value]`
/// lists, for `attributes.js`.
/// The template whose contents the argument is, or null.
pub(crate) fn template_host(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let Some(cap) = args.first().and_then(|fragment| element_cap(fragment, ctx)).map(|cap| cap.current()) else {
        return Ok(JsValue::null());
    };
    let host = cap.host.doc.borrow().template_host(cap.node);
    host.map_or(Ok(JsValue::null()), |host| node_to_js(&cap.host, host, ctx))
}

pub(crate) fn raw_attributes(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = args.first().and_then(|element| element_cap(element, ctx))
        .ok_or_else(|| JsNativeError::typ().with_message("Expected an Element"))?
        .current();
    let attributes = cap.host.doc.borrow().attributes(cap.node).unwrap_or_default().to_vec();
    let mut items = Vec::with_capacity(attributes.len());
    for attribute in attributes {
        let optional = |text: Option<&str>| text.map_or_else(JsValue::null, |text| JsString::from(text).into());
        let entry = [
            optional(attribute.namespace.as_ref().map(Namespace::as_str)),
            optional(attribute.prefix.as_deref()),
            JsString::from(attribute.name.as_str()).into(),
            JsString::from(attribute.value.as_str()).into(),
        ];
        items.push(JsValue::from(JsArray::from_iter(entry, ctx)));
    }
    Ok(JsArray::from_iter(items, ctx).into())
}

pub(crate) fn remove_attribute_ns(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let cap = args.first().and_then(|element| element_cap(element, ctx))
        .ok_or_else(|| JsNativeError::typ().with_message("Expected an Element"))?
        .current();
    let namespace = args.get(1).cloned().unwrap_or_default();
    let namespace = if namespace.is_null_or_undefined() { None } else { Some(arg_string(args, 1, ctx)?) };
    let local = arg_string(args, 2, ctx)?;
    if namespace.is_none() {
        el_remove_attribute(&JsValue::undefined(), &[JsString::from(local.as_str()).into()], &cap, ctx)?;
    } else {
        cap.host.doc.borrow_mut().remove_attribute_ns(cap.node, namespace.as_deref(), &local);
        cap.host.mark_dirty();
    }
    finish_dom_operation(&cap.host, ctx);
    Ok(JsValue::undefined())
}

fn el_get_title(_t: &JsValue, _a: &[JsValue], cap: &ElCap, _ctx: &mut Context) -> JsResult2<JsValue> {
    let doc = cap.host.doc.borrow();
    Ok(JsValue::from(JsString::from(
        doc.get_attribute(cap.node, "title").unwrap_or(""),
    )))
}

fn el_set_title(_t: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult2<JsValue> {
    el_set_attr_string("title", args, cap, ctx)
}
