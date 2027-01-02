//! Document state parked outside the JavaScript engine while another realm runs.

use std::cell::Cell;
use std::collections::HashMap;
use std::mem;
use std::rc::{Rc, Weak};

use boa_engine::realm::Realm;
use boa_engine::{JsObject, JsResult};
use donnatella_dom::{Document, FrameInitialization, NodeId};

use crate::{
    DomHost, JsEngine, Loader, NavigationInitiator, Origin, OriginSource, WindowProxy,
    bindings::child_document::{ChildDocument, Container},
    image_loading::LazyImages,
};

/// Realm creation services shared by the live documents in a JS context.
pub(crate) struct RealmAgent {
    pub(crate) blob_urls: Rc<crate::blob_url::BlobUrlStore>,
    /// Until Boa can identify the script that threw, protect timer errors
    /// across the callable stack of all documents in this agent.
    pub(crate) loaded_opaque_classic: Cell<bool>,
    pub(crate) window_hooks: Rc<crate::window_proxy::WindowHooks>,
    pub(crate) reflection: crate::window_proxy::Reflection,
}

pub struct InitialFrame {
    pub initialization: FrameInitialization,
    pub document: DocumentRealm,
}

/// An embedded document that shares an engine's JavaScript context.
pub struct DocumentRealm {
    agent: Weak<RealmAgent>,
    lifetime: Rc<()>,
    realm: Realm,
    host: Rc<DomHost>,
    origin: Origin,
    /// Whether this realm's document was created by an SVG XML navigation.
    is_svg: bool,
    window: Option<(WindowProxy, JsObject)>,
    lazy_images: Option<LazyImages>,
    auto_image_sizes: HashMap<NodeId, donnatella_render::ImageSourceSize>,
}

impl DocumentRealm {
    pub fn host(&self) -> &Rc<DomHost> {
        &self.host
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn window_proxy(&self) -> Option<&WindowProxy> {
        self.window.as_ref().map(|(window, _)| window)
    }

    fn exchange(&mut self, engine: &mut JsEngine) {
        self.realm = engine.ctx.enter_realm(self.realm.clone());
        mem::swap(&mut self.host, &mut engine.host);
        mem::swap(&mut self.origin, &mut engine.origin);
        mem::swap(&mut self.lazy_images, &mut engine.lazy_images);
        mem::swap(&mut self.auto_image_sizes, &mut engine.auto_image_sizes);
    }
}

impl Drop for DocumentRealm {
    fn drop(&mut self) {
        if let Some((window, global)) = &self.window {
            window.detach(global);
        }
        self.host.retire();
    }
}

/// Restore the active document even when a Rust callback unwinds.
struct ActiveDocument<'a> {
    parked: &'a mut DocumentRealm,
    engine: &'a mut JsEngine,
}

impl Drop for ActiveDocument<'_> {
    fn drop(&mut self) {
        self.parked.exchange(self.engine);
    }
}

impl JsEngine {
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn frame_target_name(&self) -> Option<String> {
        crate::bindings::document_window_proxy(&self.host)?.frame_target_name()
    }

    /// Initialize an embedded document in a new realm of this engine.
    pub fn create_document_realm(
        &mut self,
        doc: Document,
        loader: Option<Loader>,
        opaque_origin: bool,
        inherited_origin: Option<&Origin>,
    ) -> JsResult<DocumentRealm> {
        self.create_window_document_realm(doc, loader, opaque_origin, inherited_origin, None)
    }

    /// Initialize a navigable whose global this value follows the child slot.
    pub fn create_window_document_realm(
        &mut self,
        doc: Document,
        loader: Option<Loader>,
        opaque_origin: bool,
        inherited_origin: Option<&Origin>,
        existing_window: Option<WindowProxy>,
    ) -> JsResult<DocumentRealm> {
        let window = self.child_window(existing_window)?;
        let blob_origin = doc.url.as_deref().is_some_and(|url| {
            self.agent.blob_urls.is_available(url, &self.origin)
        }).then_some((&self.origin, false));
        let inheritance = blob_origin.or_else(|| {
            inherited_origin.map(|origin| (origin, self.host.allow_local_files.get()))
        });
        self.agent.create_realm(
            doc,
            loader,
            opaque_origin,
            inheritance,
            window,
            &mut self.ctx,
        )
    }

    /// Initialize a blank navigation using the initiating document's provenance.
    pub fn create_window_document_realm_with_initiator(
        &mut self,
        mut doc: Document,
        loader: Option<Loader>,
        opaque_origin: bool,
        initiator: &NavigationInitiator,
        existing_window: Option<WindowProxy>,
    ) -> JsResult<DocumentRealm> {
        let window = self.child_window(existing_window)?;
        doc.inherited_base_url = Some(initiator.base_url.clone());
        let inheritance = Some((&initiator.origin, initiator.allow_local_files));
        self.agent.create_realm(
            doc,
            loader,
            opaque_origin,
            inheritance,
            window,
            &mut self.ctx,
        )
    }

    fn child_window(&mut self, existing_window: Option<WindowProxy>) -> JsResult<WindowProxy> {
        match existing_window {
            Some(window) if window.belongs_to(&self.host) => Ok(window),
            Some(_) => Err(boa_engine::JsNativeError::typ()
                .with_message("Window proxy belongs to a different embedding document")
                .into()),
            None => WindowProxy::new_child(
                self.agent.reflection.clone(),
                &self.host,
                self.origin.clone(),
                &mut self.ctx,
            ),
        }
    }

    /// Transfer a frame's initial blank realm to its browser worker once the
    /// worker is ready to commit a navigation or keep the blank document.
    pub fn take_initial_frame(
        &mut self,
        node: NodeId,
        connection: u64,
    ) -> JsResult<Option<InitialFrame>> {
        if !Container::Frame(connection).is_current(&self.host.doc.borrow(), node) {
            return Ok(None);
        }
        ensure_initial_frame(&self.host, node, &mut self.ctx)?;
        Ok(self.host.initial_frames.borrow_mut().remove(&node))
    }

    /// Resolve a Location write made before the browser takes over a frame.
    pub fn take_initial_frame_navigation(
        &mut self,
        node: NodeId,
        connection: u64,
    ) -> Option<crate::NavigationRequest> {
        self.with_initial_frame(node, connection, |engine| engine.take_navigation_request()).flatten()
    }

    /// Run work in an already exposed initial frame without committing its navigation.
    pub fn with_initial_frame<T>(
        &mut self,
        node: NodeId,
        connection: u64,
        run: impl FnOnce(&mut Self) -> T,
    ) -> Option<T> {
        let container = Container::Frame(connection);
        if !container.is_current(&self.host.doc.borrow(), node) {
            return None;
        }
        let mut initial = self.host.initial_frames.borrow_mut().remove(&node)?;
        let result = self.with_document(&mut initial.document, run);
        if container.is_current(&self.host.doc.borrow(), node) {
            self.host.initial_frames.borrow_mut().insert(node, initial);
        }
        Some(result)
    }

    /// Visit exposed initial frames in document order.
    pub fn for_each_initial_frame(&mut self, mut run: impl FnMut(&mut Self)) {
        if self.host.initial_frames.borrow().is_empty() {
            return;
        }
        let frames: Vec<_> = {
            let doc = self.host.doc.borrow();
            doc.document_tree_navigable_containers()
                .filter(|&node| doc.is_frame_element(node))
                .map(|node| (node, doc.frame_connection_epoch(node)))
                .collect()
        };
        for (node, connection) in frames {
            self.with_initial_frame(node, connection, &mut run);
        }
    }

    /// Register the live document committed by an object resource.
    /// The caller must clear the association when the resource is replaced
    /// by a non-document representation.
    pub fn set_object_document(&self, node: NodeId, revision: u64, child: Option<&DocumentRealm>) {
        self.set_child_document(node, Container::Object(revision), child);
    }

    /// Register the live document committed by the current embed resource.
    pub fn set_embed_document(&self, node: NodeId, revision: u64, child: Option<&DocumentRealm>) {
        self.set_child_document(node, Container::Embed(revision), child);
    }

    /// Commit a child to the iframe's current connection.
    pub fn set_iframe_document(&self, node: NodeId, child: Option<&DocumentRealm>) {
        let is_iframe = {
            let doc = self.host.doc.borrow();
            doc.is_live_node(node) && doc.is_html_element(node, "iframe")
        };
        if is_iframe {
            self.set_frame_document(node, child);
        }
    }

    /// Commit a child to the frame or iframe's current connection. Source
    /// changes leave the registered document visible until a new commit.
    pub fn set_frame_document(&self, node: NodeId, child: Option<&DocumentRealm>) {
        let epoch = {
            let doc = self.host.doc.borrow();
            if !doc.is_frame_element(node) {
                return;
            }
            doc.frame_connection_epoch(node)
        };
        self.set_child_document(node, Container::Frame(epoch), child);
    }

    fn set_child_document(
        &self,
        node: NodeId,
        container: Container,
        child: Option<&DocumentRealm>,
    ) {
        if !container.is_current(&self.host.doc.borrow(), node) {
            return;
        }
        match child {
            Some(child) if child.agent.as_ptr() == Rc::as_ptr(&self.agent) => {
                register_child_document(&self.host, &self.origin, node, container, child);
                let initial = self.host.initial_frames.borrow_mut().remove(&node);
                drop(initial);
            }
            None => {
                self.host.child_documents.borrow_mut().remove(&node);
                let initial = self.host.initial_frames.borrow_mut().remove(&node);
                drop(initial);
            }
            Some(_) => {}
        }
    }

    /// Operate on an embedded document using its realm and the shared context.
    pub fn with_document<R>(
        &mut self,
        document: &mut DocumentRealm,
        action: impl FnOnce(&mut Self) -> R,
    ) -> R {
        assert!(
            document.agent.as_ptr() == Rc::as_ptr(&self.agent),
            "the document realm belongs to a different JavaScript engine"
        );
        document.exchange(self);
        let active = ActiveDocument {
            parked: document,
            engine: self,
        };
        action(active.engine)
    }
}

impl RealmAgent {
    /// Enter a fresh realm whose ECMAScript global this is already the proxy.
    pub(crate) fn enter_window_realm(
        &self,
        window: &WindowProxy,
        origin: &Origin,
        ctx: &mut boa_engine::Context,
    ) -> JsResult<Realm> {
        self.window_hooks.prepare(window);
        let previous = ctx.realm().clone();
        let realm = ctx.create_realm();
        self.window_hooks.clear();
        ctx.enter_realm(previous);
        let realm = realm?;
        let previous = ctx.enter_realm(realm.clone());
        let global = ctx.global_object();
        window.attach(global.clone(), origin.clone());
        realm.host_defined_mut().insert(window.clone());
        if let Err(error) = crate::window_proxy::install_interface(ctx) {
            window.detach(&global);
            ctx.enter_realm(previous);
            return Err(error);
        }
        Ok(previous)
    }

    fn create_realm(
        self: &Rc<Self>,
        doc: Document,
        loader: Option<Loader>,
        opaque_origin: bool,
        inheritance: Option<(&Origin, bool)>,
        window: WindowProxy,
        ctx: &mut boa_engine::Context,
    ) -> JsResult<DocumentRealm> {
        let opaque_origin = opaque_origin || doc.policy.sandboxed_origin();
        let origin = inheritance.map_or_else(
            || Origin::for_url(doc.url.as_deref(), opaque_origin),
            |(origin, _)| Origin::for_document(OriginSource::Inherited(origin), opaque_origin),
        );
        let local_file_policy = inheritance.map(|(_, policy)| policy);
        let is_svg = doc.is_xml && doc.content_type == Some("image/svg+xml");
        let previous = self.enter_window_realm(&window, &origin, ctx)?;
        let realm = ctx.realm().clone();
        let global = ctx.global_object();
        let installed = JsEngine::install_document(
            doc,
            loader,
            None,
            opaque_origin,
            local_file_policy,
            &origin,
            self,
            ctx,
        )
        .and_then(|host| {
            if let Some(owner) = window.owner_host() {
                host.navigation_sandbox.set(owner.navigation_sandbox.get().intersect(host.navigation_sandbox.get()));
                // Share the transport. Requests still use this document's URL
                // and origin policy when scripts call fetch or XHR.
                *host.requester.borrow_mut() = owner.requester.borrow().clone();
            }
            window.install_location(&host, ctx)?;
            Ok(host)
        });
        ctx.enter_realm(previous);
        let host = match installed {
            Ok(host) => host,
            Err(error) => {
                window.detach(&global);
                return Err(error);
            }
        };
        Ok(DocumentRealm {
            agent: Rc::downgrade(self),
            lifetime: Rc::new(()),
            realm,
            host,
            origin,
            is_svg,
            window: Some((window, global)),
            lazy_images: None,
            auto_image_sizes: HashMap::new(),
        })
    }
}

fn register_child_document(
    owner: &Rc<DomHost>,
    owner_origin: &Origin,
    node: NodeId,
    container: Container,
    child: &DocumentRealm,
) {
    let window = child.window_proxy();
    if let Some(window) = window {
        let doc = owner.doc.borrow();
        let initial_name = match container {
            Container::Frame(_) => None,
            Container::Object(_) | Container::Embed(_) => doc.content_attribute(node, "name"),
        };
        if !window.belongs_to(owner) || !window.bind_container(node, container, initial_name) {
            return;
        }
        child.host.has_embedding_element.set(true);
    }
    owner.child_documents.borrow_mut().insert(
        node,
        ChildDocument {
            container,
            lifetime: Rc::downgrade(&child.lifetime),
            owner_origin: owner_origin.clone(),
            origin: child.origin.clone(),
            is_svg: child.is_svg,
            window: window.map(WindowProxy::object),
            host: Rc::downgrade(&child.host),
        },
    );
}

pub(crate) fn prune_initial_frames(owner: &DomHost) {
    if owner.initial_frames.borrow().is_empty() {
        return;
    }
    let stale: Vec<_> = {
        let Ok(doc) = owner.doc.try_borrow() else {
            return;
        };
        owner
            .initial_frames
            .borrow_mut()
            .extract_if(|&node, child| {
                !Container::Frame(child.initialization.connection_epoch).is_current(&doc, node)
            })
            .collect()
    };
    {
        let mut committed = owner.child_documents.borrow_mut();
        for (node, initial) in &stale {
            if committed.get(node).is_some_and(|child| {
                matches!(child.container, Container::Frame(epoch)
                    if epoch == initial.initialization.connection_epoch)
            }) {
                committed.remove(node);
            }
        }
    }
    drop(stale);
}

pub(crate) fn ensure_initial_frame(
    owner: &Rc<DomHost>,
    node: NodeId,
    ctx: &mut boa_engine::Context,
) -> JsResult<()> {
    if !owner.has_browsing_context.get() {
        return Ok(());
    }
    let Some((agent, owner_origin)) = owner.realm_agent.borrow().clone() else {
        return Ok(());
    };
    let Some(agent) = agent.upgrade() else {
        return Ok(());
    };
    prune_initial_frames(owner);
    {
        let doc = owner.doc.borrow();
        if !doc.is_frame_element(node) || !doc.is_connected(node) {
            return Ok(());
        }
        if owner
            .child_documents
            .borrow()
            .get(&node)
            .is_some_and(|child| {
                child.lifetime.upgrade().is_some() && child.container.is_current(&doc, node)
            })
        {
            return Ok(());
        }
    }
    let (initialization, scripting_enabled) = {
        let mut doc = owner.doc.borrow_mut();
        let Some(initialization) = doc.take_frame_initialization(node) else {
            return Ok(());
        };
        (initialization, doc.scripting_enabled)
    };
    let permits = |flag: &str| {
        initialization.sandbox.as_deref().is_none_or(|sandbox| {
            sandbox
                .split_ascii_whitespace()
                .any(|token| token.eq_ignore_ascii_case(flag))
        })
    };
    let mut doc = donnatella_html::parse_document_with_scripting(
        "",
        scripting_enabled && permits("allow-scripts"),
    );
    let fallback = initialization
        .fallback_base_url
        .as_deref()
        .unwrap_or("about:blank");
    let fallback_url = donnatella_net::Url::parse(fallback).ok();
    let base = initialization
        .base_href
        .as_deref()
        .and_then(|href| {
            donnatella_net::Url::parse_with_base_and_encoding(href, fallback_url.as_ref(), initialization.base_encoding).ok()
        })
        .filter(|url| !matches!(url.scheme(), "data" | "javascript"))
        .filter(|url| owner.doc.borrow().policy.allows("base-uri", &url.to_string()))
        .or(fallback_url);
    let initial_url = initialization
        .src
        .as_deref()
        .filter(|_| initialization.srcdoc.is_none())
        .and_then(|src| donnatella_net::Url::parse_with_base(src, base.as_ref()).ok())
        .filter(crate::is_about_blank)
        .map_or_else(|| "about:blank".into(), |url| url.to_string());
    doc.set_url(Some(initial_url));
    let mut policy = owner.doc.borrow().policy.inherited();
    if let Some(sandbox) = initialization.sandbox.as_deref() {
        policy.restrict_sandbox(donnatella_dom::Sandbox::parse(sandbox));
    }
    doc.set_policy(policy);
    doc.inherited_base_url = Some(base.map_or_else(|| fallback.to_owned(), |url| url.to_string()));

    let opaque_origin = owner.opaque_origin.get() || !permits("allow-same-origin");
    let window =
        WindowProxy::new_child(agent.reflection.clone(), owner, owner_origin.clone(), ctx)?;
    let document = agent.create_realm(
        doc,
        owner.loader.clone(),
        opaque_origin,
        Some((&owner_origin, owner.allow_local_files.get())),
        window,
        ctx,
    )?;
    if let Some(loader) = owner.script_loader.borrow().clone() {
        crate::set_script_resource_loader(&document.host, loader);
    }
    document.host.script_cors_client.replace(owner.script_cors_client.borrow().clone());
    document.host.inherit_initial_stylesheet_loader(owner);
    document.host.device_pixel_ratio.set(owner.device_pixel_ratio.get());
    document
        .host
        .ready_state
        .set(crate::script::ReadyState::Complete);
    document.host.history_scroll_restoration.set(Some(crate::HistoryScrollRestoration::Auto));
    document
        .host
        .forms_allowed
        .set(document.host.forms_allowed.get() && owner.forms_allowed.get() && permits("allow-forms"));
    let inherited_navigation = owner.navigation_sandbox.get();
    let navigation = if initialization.sandbox.is_some() {
        inherited_navigation.restrict(
            permits("allow-top-navigation"),
            permits("allow-top-navigation-by-user-activation"),
        )
    } else {
        inherited_navigation
    };
    document.host.navigation_sandbox.set(navigation.intersect(document.host.navigation_sandbox.get()));
    register_child_document(
        owner,
        &owner_origin,
        node,
        Container::Frame(initialization.connection_epoch),
        &document,
    );
    owner.initial_frames.borrow_mut().insert(
        node,
        InitialFrame {
            initialization,
            document,
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(markup: &str, url: &str) -> Document {
        let mut document = donnatella_html::parse(markup);
        document.set_url(Some(url.to_owned()));
        document
    }

    #[test]
    fn frameset_queries_follow_an_owner_resize_in_the_same_task() {
        let url = "https://example.test/";
        let mut engine = JsEngine::new(page(
            "<iframe id='owner' style='width:320px;height:180px;border:7px solid'></iframe>",
            url,
        )).unwrap();
        let owner = engine.host.doc.borrow().get_element_by_id("owner").unwrap();
        let initial = engine.take_initial_frame(owner, 0).unwrap().unwrap();
        let mut frameset = engine.create_window_document_realm(
            page("<frameset cols='120,*' frameborder=0><frame><frame id='right'></frameset>", url),
            None, false, None, initial.document.window_proxy().cloned(),
        ).unwrap();
        engine.set_frame_document(owner, Some(&frameset));
        engine.with_document(&mut frameset, |child| child.set_viewport(320.0, Some(180.0)));
        engine.eval(r#"
            const owner = document.getElementById('owner');
            const child = owner.contentWindow;
            const framesetDoc = child.document;
            const right = framesetDoc.getElementById('right');
            let resizeCount = 0, documentResizeCount = 0;
            child.addEventListener('resize', event => {
                if (event instanceof child.Event && event.isTrusted && event.target === child &&
                    event.currentTarget === child && !event.bubbles) resizeCount++;
            });
            framesetDoc.addEventListener('resize', () => documentResizeCount++);
            const bounds = () => {
                const { x, y, width, height } = right.getBoundingClientRect();
                return [x, y, width, height].join(',');
            };
            if (bounds() !== '120,0,200,180') throw Error(bounds());
            owner.style.width = '418px';
            owner.style.height = '264px';
            if (bounds() !== '120,0,298,264') throw Error(bounds());
            if (child.innerWidth !== 418 || child.innerHeight !== 264) throw Error('viewport');
            if (resizeCount || documentResizeCount) throw Error('synchronous resize event');
        "#).unwrap();
        engine.with_document(&mut frameset, |child| child.dispatch_viewport_resize()).unwrap();
        engine.eval(r#"
            if (resizeCount !== 1 || documentResizeCount) throw Error('resize event target');
            owner.style.display = 'none';
            if (right.getClientRects().length !== 0 || bounds() !== '0,0,0,0') throw Error('hidden geometry');
            if (child.innerWidth !== 418 || owner.contentWindow !== child) throw Error('hidden window');
            owner.style.display = '';
            if (bounds() !== '120,0,298,264') throw Error('shown geometry');
            owner.remove();
            if (owner.contentWindow !== null || framesetDoc.defaultView !== null ||
                bounds() !== '0,0,0,0') throw Error('detached geometry');
        "#).unwrap();
    }

    #[test]
    fn window_messages_check_origins_and_exchange_cloned_payloads() {
        let mut engine = JsEngine::new(page(
            "<iframe id='receiver'></iframe>",
            "https://example.test/",
        )).unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("receiver").unwrap();
        let initial = engine.take_initial_frame(node, 0).unwrap().unwrap();
        let mut receiver = engine.create_window_document_realm(
            page("<p>child</p>", "https://other.test:8443/"), None, false, None,
            initial.document.window_proxy().cloned(),
        ).unwrap();
        engine.set_frame_document(node, Some(&receiver));
        drop(initial);

        engine.with_document(&mut receiver, |child| {
            child.eval(r#"
                var received = 0;
                onmessage = event => {
                    received++;
                    const data = event.data;
                    const method = parent.postMessage;
                    parent.postMessage({valid: event.origin === 'https://example.test' &&
                        event.source === parent && event.isTrusted && event instanceof MessageEvent &&
                        method === parent.postMessage && Object.getPrototypeOf(method) === Function.prototype &&
                        Object.isFrozen(event.ports) && data.value === 7 && data.self === data &&
                        data.date instanceof Date && data.date.getTime() === 123 && data.date === data.sameDate &&
                        data.buffer instanceof ArrayBuffer && data.buffer.resizable && data.buffer.maxByteLength === 8 &&
                        new Uint8Array(data.buffer)[0] === 42 &&
                        Object.getPrototypeOf(data) === Object.prototype}, 'https://example.test/');
                };
            "#).unwrap();
        });
        assert_eq!(engine.eval(r#"
            const recipient = document.getElementById('receiver').contentWindow;
            let answer = null;
            onmessage = event => {
                answer = event.source === recipient && event.origin === 'https://other.test:8443' &&
                    event.data.valid && event.isTrusted;
            };
            let invalidOrigin = false, invalidData = false;
            try { recipient.postMessage(0, 'not an origin'); }
            catch (error) { invalidOrigin = error instanceof DOMException && error.name === 'SyntaxError'; }
            try { recipient.postMessage(() => 0, '*'); }
            catch (error) { invalidData = error instanceof DOMException && error.name === 'DataCloneError'; }
            recipient.postMessage('wrong port', 'https://other.test');
            recipient.postMessage('default origin');
            const buffer = new ArrayBuffer(4, {maxByteLength: 8});
            new Uint8Array(buffer)[0] = 42;
            const date = new Date(123);
            const payload = {value: 7, date, sameDate: date, buffer};
            payload.self = payload;
            recipient.postMessage(payload, {targetOrigin: 'https://other.test:8443/path'});
            payload.value = 99;
            new Uint8Array(buffer)[0] = 20;
            invalidOrigin && invalidData && answer === null;
        "#).unwrap().as_boolean(), Some(true));
        engine.with_document(&mut receiver, |child| {
            assert_eq!(child.eval("received").unwrap().as_number(), Some(0.0));
            child.pump_timers().unwrap();
            assert_eq!(child.eval("received").unwrap().as_number(), Some(1.0));
        });
        engine.pump_timers().unwrap();
        assert_eq!(engine.eval("answer").unwrap().as_boolean(), Some(true));
    }

    /// The way a widget frame opens a private channel to its host page: it
    /// sends one port of a channel up with `postMessage` and talks over the other.
    #[test]
    fn window_messages_hand_message_ports_to_the_other_document() {
        let mut engine = JsEngine::new(page(
            "<iframe id='widget'></iframe>",
            "https://example.test/",
        )).unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("widget").unwrap();
        let initial = engine.take_initial_frame(node, 0).unwrap().unwrap();
        let mut widget = engine.create_window_document_realm(
            page("<p>child</p>", "https://other.test/"), None, false, None,
            initial.document.window_proxy().cloned(),
        ).unwrap();
        engine.set_frame_document(node, Some(&widget));
        drop(initial);

        engine.eval(r#"
            var log = [];
            onmessage = (event) => {
                const port = event.ports[0];
                log.push('hello ' + event.data + ' ' + event.ports.length + ' ' + Object.isFrozen(event.ports)
                    + ' ' + (port instanceof MessagePort) + ' ' + String(port));
                // messages sent before the port was listened to have waited
                port.onmessage = (message) => {
                    log.push('got ' + message.data.event + ' ' + (Object.getPrototypeOf(message.data) === Object.prototype)
                        + ' ' + message.ports.length);
                    message.ports[0].postMessage({ answer: message.data.event });
                };
            };
        "#).unwrap();
        engine.with_document(&mut widget, |child| {
            child.eval(r#"
                var log = [];
                const channel = new MessageChannel();
                parent.postMessage('widget', 'https://example.test', [channel.port2]);
                let again = '';
                try { parent.postMessage('widget', '*', [channel.port2]); } catch (error) { again = error.name; }
                const reply = new MessageChannel();
                reply.port1.onmessage = (message) => log.push('answer ' + message.data.answer);
                channel.port1.postMessage({ event: 'open' }, [reply.port2]);
                log.push(again);
            "#).unwrap();
        });
        for _ in 0..4 {
            engine.with_document(&mut widget, |child| { child.pump_timers().unwrap(); });
            engine.pump_timers().unwrap();
        }
        let host_log = engine.eval("log.join('|')").unwrap();
        assert_eq!(host_log.to_string(&mut engine.ctx).unwrap().to_std_string_lossy(), "hello widget 1 true true [object MessagePort]|got open true 1");
        engine.with_document(&mut widget, |child| {
            let log = child.eval("log.join('|')").unwrap();
            assert_eq!(log.to_string(&mut child.ctx).unwrap().to_std_string_lossy(), "DataCloneError|answer open");
        });
    }

    #[test]
    fn window_messages_transfer_array_buffers_after_serializing_the_payload() {
        let mut engine = JsEngine::new(page(
            "<iframe id='receiver'></iframe>",
            "https://example.test/",
        )).unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("receiver").unwrap();
        let initial = engine.take_initial_frame(node, 0).unwrap().unwrap();
        let mut receiver = engine.create_window_document_realm(
            page("<p>child</p>", "https://other.test/"), None, false, None,
            initial.document.window_proxy().cloned(),
        ).unwrap();
        engine.set_frame_document(node, Some(&receiver));
        drop(initial);

        engine.with_document(&mut receiver, |child| {
            child.eval(r#"
                let received = 0, valid = false;
                onmessage = ({data, ports}) => {
                    received++;
                    const {buffer, alias} = data;
                    valid = buffer instanceof ArrayBuffer && buffer === alias &&
                        buffer.resizable && buffer.maxByteLength === 8 &&
                        buffer.byteLength === 6 && new Uint8Array(buffer)[5] === 42 &&
                        ports.length === 0;
                };
            "#).unwrap();
        });
        assert_eq!(engine.eval(r#"
            const target = frames[0];
            const buffer = new ArrayBuffer(4, {maxByteLength: 8});
            const unused = new ArrayBuffer(0);
            const discarded = new ArrayBuffer(1);
            function cloneError(value, transfer) {
                try { target.postMessage(value, '*', transfer); }
                catch (error) { return error instanceof DOMException && error.name === 'DataCloneError'; }
                return false;
            }
            const rejected = cloneError(() => {}, [buffer]) &&
                cloneError(null, [buffer, buffer]) &&
                cloneError(null, [buffer, new Uint8Array(buffer)]) && !buffer.detached;
            const payload = {buffer, alias: buffer, get update() {
                buffer.resize(6);
                new Uint8Array(buffer)[5] = 42;
                return true;
            }};
            target.postMessage(payload, {targetOrigin: '*', transfer: [buffer, unused]});
            target.postMessage('discarded by origin check', 'https://example.test', [discarded]);
            rejected && buffer.detached && unused.detached && discarded.detached &&
                cloneError(null, [buffer]);
        "#).unwrap().as_boolean(), Some(true));
        engine.with_document(&mut receiver, |child| {
            child.pump_timers().unwrap();
            assert_eq!(child.eval("received === 1 && valid").unwrap().as_boolean(), Some(true));
        });
    }

    #[test]
    fn window_messages_clone_and_transfer_image_bitmaps_in_the_receiver_realm() {
        let mut engine = JsEngine::new(page(
            "<iframe id='receiver'></iframe><img id='foreign'>",
            "https://example.test/",
        )).unwrap();
        let foreign = engine.host.doc.borrow().get_element_by_id("foreign").unwrap();
        engine.update_image_requests([(
            foreign,
            crate::ImageRequest {
                options: Default::default(),
                url: "https://other.test/image.png".into(),
                natural_size: Some((1, 1)),
                bitmap: Some(donnatella_render::Image::from_rgba(1, 1, vec![255, 0, 0, 255])),
                origin_clean: false,
            },
        )]).unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("receiver").unwrap();
        let initial = engine.take_initial_frame(node, 0).unwrap().unwrap();
        let mut receiver = engine.create_window_document_realm(
            page("<p>child</p>", "https://other.test/"), None, false, None,
            initial.document.window_proxy().cloned(),
        ).unwrap();
        engine.set_frame_document(node, Some(&receiver));
        drop(initial);
        engine.with_document(&mut receiver, |child| {
            child.eval(r#"
                var received = [];
                onmessage = ({data, origin}) => {
                    const target = new OffscreenCanvas(2, 3).getContext('2d');
                    const bitmap = data.image;
                    target.drawImage(bitmap, 0, 0);
                    const dataOk = bitmap instanceof ImageBitmap && bitmap === data.alias &&
                        bitmap.width === 2 && bitmap.height === 3 &&
                        String(target.getImageData(0, 0, 1, 1).data) === '0,255,0,255';
                    received.push(dataOk && origin === 'https://example.test');
                };
            "#).unwrap();
        });
        engine.eval(r#"
            let passed = false;
            const source = new OffscreenCanvas(2, 3);
            const ctx = source.getContext('2d');
            ctx.fillStyle = 'lime';
            ctx.fillRect(0, 0, 2, 3);
            function failure(f) {
                try { f(); return false; }
                catch (error) { return error instanceof DOMException && error.name === 'DataCloneError'; }
            }
            const target = frames[0];
            (async () => {
                const clean = await createImageBitmap(source);
                const unclean = await createImageBitmap(foreign);
                const data = {image: clean, alias: clean};
                const before = new ArrayBuffer(2);
                const failed = failure(() => target.postMessage({image: unclean}, '*', [before])) &&
                    failure(() => target.postMessage(data, '*', [clean, clean])) &&
                    failure(() => target.postMessage({bad() {}}, '*', [clean]));
                const retained = before.byteLength === 2 && clean.width === 2;
                const late = failure(() => target.postMessage(null, '*', [before, unclean]));
                target.postMessage(data, '*');
                target.postMessage(data, '*', [clean]);
                passed = failed && retained && late && unclean.width === 1 &&
                    before.byteLength === 0 && clean.width === 0 && clean.height === 0;
            })();
        "#).unwrap();
        engine.pump_timers_until_quiet(5).unwrap();
        assert_eq!(engine.eval("passed").unwrap().as_boolean(), Some(true));
        engine.with_document(&mut receiver, |child| {
            child.pump_timers().unwrap();
            assert_eq!(child.eval("received.length === 2 && received.every(Boolean)").unwrap().as_boolean(), Some(true));
        });
    }

    #[test]
    fn window_messages_drop_delivery_to_replaced_documents() {
        let mut engine = JsEngine::new(page(
            "<iframe id='receiver'></iframe>",
            "https://example.test/",
        )).unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("receiver").unwrap();
        engine.eval("frames[0].postMessage('queued', '*')").unwrap();
        let mut initial = engine.take_initial_frame(node, 0).unwrap().unwrap();
        let mut receiver = engine.create_window_document_realm(
            page("<p>replacement</p>", "https://example.test/replacement"), None, false, None,
            initial.document.window_proxy().cloned(),
        ).unwrap();
        engine.set_frame_document(node, Some(&receiver));
        for target in [&mut initial.document, &mut receiver] {
            engine.with_document(target, |child| {
                child.eval("var seen = []; onmessage = event => seen.push(event.data)").unwrap();
                child.pump_timers().unwrap();
                assert_eq!(child.eval("seen.length").unwrap().as_number(), Some(0.0));
            });
        }
        engine.eval("frames[0].postMessage('active', '/')").unwrap();
        engine.with_document(&mut receiver, |child| {
            child.pump_timers().unwrap();
            assert_eq!(child.eval("seen[0] === 'active'").unwrap().as_boolean(), Some(true));
        });
    }

    #[test]
    fn frame_name_updates_the_navigable_and_survives_navigation() {
        let mut engine = JsEngine::new(page(
            "<iframe id='container' name='original'></iframe>",
            "https://example.test/",
        )).unwrap();
        let first = engine.eval(r#"
            const iframe = document.getElementById('container');
            const saved = iframe.contentWindow;
            const initial = name === '' && saved.name === 'original' && original === saved;
            iframe.name = 'changed';
            const reflected = saved.name === 'changed' && window.changed === saved &&
                window.original === undefined;
            saved.name = 'scripted';
            initial && reflected && iframe.name === 'changed' && saved.name === 'scripted' &&
                scripted === saved && window.changed === undefined;
        "#).unwrap();
        assert_eq!(first.as_boolean(), Some(true));
        let node = engine.host.doc.borrow().get_element_by_id("container").unwrap();
        let initial = engine.take_initial_frame(node, 0).unwrap().unwrap();
        let mut foreign = engine.create_window_document_realm(
            page("<p>loaded</p>", "https://other.test/"), None, false, None,
            initial.document.window_proxy().cloned(),
        ).unwrap();
        engine.set_frame_document(node, Some(&foreign));
        drop(initial);
        engine.with_document(&mut foreign, |child| {
            assert_eq!(child.frame_target_name().as_deref(), Some("scripted"));
            assert_eq!(child.eval("name === 'scripted'").unwrap().as_boolean(), Some(true));
        });
        assert_eq!(engine.eval(r#"
            try { saved.name; false; }
            catch (error) { error.name === 'SecurityError'; }
        "#).unwrap().as_boolean(), Some(true));

        let local = engine.create_window_document_realm(
            page("<p>returned</p>", "https://example.test/return"), None, false, None,
            foreign.window_proxy().cloned(),
        ).unwrap();
        engine.set_frame_document(node, Some(&local));
        let last = engine.eval(r#"
            const returned = saved === iframe.contentWindow && saved.name === 'scripted';
            iframe.remove();
            saved.name = 'detached';
            const removed = saved.name === '' && saved.closed && window.scripted === undefined;
            document.body.append(iframe);
            returned && removed && iframe.contentWindow !== saved && iframe.contentWindow.name === 'changed';
        "#).unwrap();
        assert_eq!(last.as_boolean(), Some(true));
    }

    #[test]
    fn indexed_windows_follow_live_connections_in_insertion_order() {
        let mut engine = JsEngine::new(page(
            "<iframe id='first'></iframe><div id='shadowHost'></div><object></object>",
            "https://example.test/",
        ))
        .unwrap();
        let result = engine.eval(r#"
            const first = document.getElementById('first');
            const second = document.createElement('iframe');
            document.body.prepend(second);
            const shadow = document.getElementById('shadowHost').attachShadow({mode: 'open'});
            shadow.append(document.createElement('iframe'));
            const saved = frames[0];
            const descriptor = Object.getOwnPropertyDescriptor(window, '0');
            const indexed = length === 2 && window.length === 2 &&
                saved === first.contentWindow && window[1] === second.contentWindow &&
                descriptor.value === saved && !descriptor.writable &&
                descriptor.enumerable && descriptor.configurable &&
                Reflect.ownKeys(window).slice(0, 2).join() === '0,1' &&
                0 in window && !(2 in window) && window[2] === undefined &&
                !Reflect.set(window, '2', 42) && !Reflect.defineProperty(window, '0', {value: 42}) &&
                !Reflect.deleteProperty(window, '0') && Reflect.deleteProperty(window, '2') &&
                Reflect.set(window, '01', 42) && window['01'] === 42;
            document.body.moveBefore(first, second);
            const atomic = window[0] === saved && window[1] === second.contentWindow;
            first.remove();
            const removed = saved.closed && length === 1 && window[0] === second.contentWindow;
            document.body.prepend(first);
            indexed && atomic && removed && length === 2 &&
                window[0] === second.contentWindow && window[1] === first.contentWindow &&
                window[1] !== saved;
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }

    #[test]
    fn indexed_foreign_windows_expose_only_protected_proxies() {
        let mut engine = JsEngine::new(page(
            "<iframe id='outer'></iframe>",
            "https://example.test/",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("outer").unwrap();
        let foreign = engine.create_window_document_realm(
            page("<iframe></iframe>", "https://other.test/"),
            None, false, None, None,
        ).unwrap();
        engine.set_frame_document(node, Some(&foreign));
        let result = engine.eval(r#"
            const outerWindow = frames[0];
            const nested = outerWindow[0];
            function denied(fn) {
                try { fn(); } catch (error) { return error.name === 'SecurityError'; }
                return false;
            }
            outerWindow === document.getElementById('outer').contentWindow &&
                outerWindow.length === 1 && outerWindow.frames[0] === nested &&
                Reflect.ownKeys(outerWindow)[0] === '0' &&
                Object.getOwnPropertyDescriptor(outerWindow, '0').value === nested &&
                Object.getOwnPropertyDescriptor(outerWindow, 'length').get.call(outerWindow) === 1 &&
                nested.parent === outerWindow && denied(() => nested.document) &&
                denied(() => outerWindow.document) && denied(() => outerWindow[1]) &&
                denied(() => Reflect.set(outerWindow, '0', {}));
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }

    #[test]
    fn frame_hierarchy_uses_the_same_proxy_and_active_embedding_element() {
        let mut engine = JsEngine::new(page(
            "<iframe id='outer'></iframe>",
            "https://example.test/parent",
        ))
        .unwrap();
        let result = engine.eval(r#"
            const first = document.getElementById('outer');
            const child = first.contentWindow;
            const childDoc = first.contentDocument;
            const nested = childDoc.createElement('iframe');
            childDoc.body.appendChild(nested);
            const nestedWindow = nested.contentWindow;
            const nestedDoc = nested.contentDocument;
            const identity = this === globalThis && (function() { return this; })() === window &&
                top === window && parent === window && frameElement === null &&
                child.parent === window && child.top === window && child.frameElement === first &&
                nestedWindow.parent === child && nestedWindow.top === window &&
                nestedWindow.frameElement === nested &&
                Object.getPrototypeOf(nestedWindow.frameElement) === child.HTMLIFrameElement.prototype;
            first.remove();
            identity && child.closed && nestedWindow.closed &&
                childDoc.defaultView === null && nestedDoc.defaultView === null;
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }

    #[test]
    fn foreign_frame_ancestors_stay_proxied_and_hide_parent_state() {
        let mut engine = JsEngine::new(page(
            "<iframe id='child'></iframe>",
            "https://example.test/parent",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
        let mut foreign = engine
            .create_window_document_realm(
                page("<p>foreign</p>", "https://other.test/"),
                None,
                false,
                None,
                None,
            )
            .unwrap();
        engine.set_iframe_document(node, Some(&foreign));
        engine.eval("window.parent = 'author value';").unwrap();
        engine.with_document(&mut foreign, |child| {
            let result = child
                .eval(
                    r#"
                const denied = read => {
                    try { read(); } catch (e) { return e.name === 'SecurityError'; }
                    return false;
                };
                const ownDescriptor = Object.getOwnPropertyDescriptor(parent, 'parent');
                parent === top && parent.parent === parent && top.top === top &&
                    frameElement === null &&
                    Object.getPrototypeOf(parent) === null &&
                    Reflect.ownKeys(parent).includes('top') &&
                    ownDescriptor.get.call(parent) === parent &&
                    denied(() => parent.document) &&
                    denied(() => top.frameElement) &&
                    denied(() => Object.getOwnPropertyDescriptor(top, 'document')) &&
                    denied(() => parent.location.href) &&
                    denied(() => { parent.location.href = '/blocked' });
            "#,
                )
                .unwrap();
            assert_eq!(result.as_boolean(), Some(true));
        });
        assert!(engine.take_navigation_request().is_none());
    }

    #[test]
    fn response_sandbox_checks_top_location_writes_before_and_after_activation() {
        let url = "https://example.test/child";
        for permission in [
            "",
            "allow-top-navigation-by-user-activation",
            "allow-top-navigation",
        ] {
            let mut engine = JsEngine::new(page("<iframe id=child></iframe>", "https://example.test/parent")).unwrap();
            let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
            let mut document = page("<p>Child</p>", url);
            document.set_policy(donnatella_dom::Policy::response(url, &[
                ("Content-Security-Policy".into(), format!("sandbox allow-scripts allow-same-origin {permission}")),
            ]));
            let mut child = engine.create_window_document_realm(document, None, false, None, None).unwrap();
            engine.set_iframe_document(node, Some(&child));

            for activated in [false, true] {
                let expected = permission == "allow-top-navigation"
                    || activated && permission == "allow-top-navigation-by-user-activation";
                engine.with_document(&mut child, |child| {
                    if activated { child.notify_user_activation(std::time::Instant::now()); }
                    let allowed = child.eval("
                        (() => {
                            try { top.location.href = '/next'; return true; }
                            catch (error) {
                                if (error.name !== 'SecurityError') throw error;
                                return false;
                            }
                        })()
                    ").unwrap();
                    assert_eq!(allowed.as_boolean(), Some(expected));
                });
                assert_eq!(engine.take_navigation_request().is_some(), expected);
            }
        }
    }

    #[test]
    fn same_origin_sandbox_checks_ancestor_location_writes() {
        let mut engine = JsEngine::new(page(
            "<iframe id='child' sandbox='allow-scripts allow-same-origin allow-top-navigation-by-user-activation'></iframe>",
            "https://example.test/parent",
        )).unwrap();
        engine.set_child_history_length(1);
        let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
        let mut child = engine
            .take_initial_frame(node, 0)
            .unwrap()
            .unwrap()
            .document;
        engine.with_document(&mut child, |child| {
            let result = child
                .eval(
                    r#"
                let blocked = false;
                try { parent.location.href = '/must-not-navigate'; }
                catch (e) { blocked = e.name === 'SecurityError'; }
                let stateBlocked = false;
                try { parent.history.replaceState({wrong: true}, '', '/must-not-rewrite'); }
                catch (e) { stateBlocked = e.name === 'SecurityError'; }
                blocked && stateBlocked && parent.history.state === null
                    && parent.document.URL === 'https://example.test/parent';
            "#,
                )
                .unwrap();
            assert_eq!(result.as_boolean(), Some(true));
        });
        assert!(engine.take_navigation_request().is_none());
        assert!(engine.take_history_edits().is_empty());
        engine.with_document(&mut child, |child| {
            child.notify_user_activation(std::time::Instant::now());
            child.eval("top.location.href = '/allowed';").unwrap();
        });
        assert!(matches!(engine.take_navigation_request(),
            Some(crate::NavigationRequest::Load { url, .. }) if url == "https://example.test/allowed"));
    }

    #[test]
    fn blank_navigation_uses_the_initiating_document_instead_of_the_frame_owner() {
        use crate::NavigationRequest::Load;

        let mut engine = JsEngine::new(page(
            "<base href='/local-assets/'><iframe id='child'></iframe>",
            "file:///pages/parent.html",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
        let parent = engine.navigation_initiator();
        let mut remote = engine
            .create_window_document_realm(
                page(
                    "<base href='/remote-assets/'>",
                    "https://example.test/remote",
                ),
                None,
                false,
                None,
                None,
            )
            .unwrap();
        engine.set_iframe_document(node, Some(&remote));
        let (url, initiator) = engine.with_document(&mut remote, |child| {
            let remote = child.navigation_initiator();
            child.eval("location.replace('about:blank?next#tag'); document.querySelector('base').href = '/later/'").unwrap();
            let Some(Load { url, replace: true, initiator: Some(initiator) }) = child.take_navigation_request() else {
                panic!("expected a blank navigation with provenance");
            };
            assert_eq!(initiator, remote);
            assert_eq!(initiator.base_url, "https://example.test/remote-assets/");
            assert!(!initiator.allow_local_files && !initiator.origin.same_origin(&parent.origin));
            assert_eq!(url, "about:blank?next#tag");
            (url, initiator)
        });

        let mut blank = engine
            .create_window_document_realm_with_initiator(
                page("<p>blank</p>", &url),
                None,
                false,
                &initiator,
                remote.window_proxy().cloned(),
            )
            .unwrap();
        engine.set_iframe_document(node, Some(&blank));
        assert_eq!(blank.origin(), &initiator.origin);
        engine.with_document(&mut blank, |child| {
            assert_eq!(child.navigation_initiator(), initiator);
        });
        let parent_access = engine
            .eval(
                r#"
            const frame = document.getElementById('child');
            frame.contentWindow.location.href = 'about:blank#parent';
            frame.contentDocument === null;
        "#,
            )
            .unwrap();
        assert_eq!(parent_access.as_boolean(), Some(true));
        engine.with_document(&mut blank, |child| {
            assert_eq!(
                child.take_navigation_request(),
                Some(Load {
                    url: "about:blank#parent".into(),
                    replace: false,
                    initiator: Some(parent),
                })
            );
        });
    }

    #[test]
    fn frameset_frame_accessors_follow_the_committed_child_connection() {
        let mut engine = JsEngine::new(page(
            "<frameset id='layout'><frame id='child' src='/first'></frameset>",
            "https://example.test/parent",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
        let first = engine
            .create_window_document_realm(
                page("<p>first</p>", "https://example.test/first"),
                None,
                false,
                None,
                None,
            )
            .unwrap();
        engine.set_frame_document(node, Some(&first));
        let local = engine
            .eval(
                r#"
            const child = document.getElementById('child');
            const savedWindow = child.contentWindow;
            const savedDocument = child.contentDocument;
            const getters = ['contentWindow', 'contentDocument'];
            const branded = getters.every(name => {
                const get = Object.getOwnPropertyDescriptor(HTMLFrameElement.prototype, name).get;
                try { get.call(document.createElement('iframe')); }
                catch (error) { return error instanceof TypeError; }
                return false;
            });
            child.src = 'https://other.test/next';
            branded && child instanceof HTMLFrameElement && !('getSVGDocument' in child) &&
                savedWindow === child.contentWindow && savedDocument === child.contentDocument &&
                savedWindow.document === savedDocument && savedDocument.defaultView === savedWindow;
        "#,
            )
            .unwrap();
        assert_eq!(local.as_boolean(), Some(true));
        engine
            .eval(
                "var loaded = false; child.onload = event => { loaded = event.target === child; }",
            )
            .unwrap();
        engine
            .dispatch_ui_event(
                node,
                crate::UiEvent {
                    kind: "load",
                    bubbles: false,
                    cancelable: false,
                },
            )
            .unwrap();
        assert_eq!(engine.eval("loaded").unwrap().as_boolean(), Some(true));

        let foreign = engine
            .create_window_document_realm(
                page("<p>foreign</p>", "https://other.test/next"),
                None,
                false,
                None,
                first.window_proxy().cloned(),
            )
            .unwrap();
        engine.set_frame_document(node, Some(&foreign));
        drop(first);
        let cross_origin = engine
            .eval("child.contentWindow === savedWindow && child.contentDocument === null && !savedWindow.closed")
            .unwrap();
        assert_eq!(cross_origin.as_boolean(), Some(true));

        let removed = engine
            .eval(
                r#"
            const layout = document.getElementById('layout');
            child.remove();
            const detached = child.contentWindow === null && child.contentDocument === null;
            layout.append(child);
            detached && child.isConnected && child.contentWindow !== savedWindow &&
                child.contentDocument.URL === 'about:blank' && savedWindow.closed;
        "#,
            )
            .unwrap();
        assert_eq!(removed.as_boolean(), Some(true));
    }

    #[test]
    fn initial_frames_capture_base_and_sandbox_before_first_access() {
        let mut engine = JsEngine::new(page(
            "<base href='/original/'><iframe id='from-parser' src='about:blank?initial#target'></iframe>",
            "https://example.test/page",
        ))
        .unwrap();
        let result = engine.eval(r#"
            const base = document.querySelector('base');
            base.href = '/second/';
            const parser = document.getElementById('from-parser');
            const frame = document.createElement('iframe');
            const detached = frame.contentWindow === null && frame.contentDocument === null;
            document.body.append(frame);
            base.href = '/third/';
            const liveWindow = frame.contentWindow;
            const liveDocument = frame.contentDocument;
            const script = liveDocument.createElement('script');
            script.textContent = 'window.initialScriptRan = true';
            liveDocument.body.appendChild(script);
            const valid = detached && liveWindow.initialScriptRan === true &&
                window.initialScriptRan === undefined && parser.contentDocument.baseURI === 'https://example.test/original/' &&
                parser.contentDocument.location.toString() === 'about:blank?initial#target' &&
                liveDocument.baseURI === 'https://example.test/second/' &&
                liveDocument.doctype === null && liveDocument.compatMode === 'BackCompat' &&
                liveDocument.childNodes.length === 1 && liveDocument.firstChild === liveDocument.documentElement &&
                liveDocument.head.parentNode === liveDocument.documentElement &&
                liveDocument.body.parentNode === liveDocument.documentElement &&
                liveDocument.readyState === 'complete' && liveDocument.defaultView === liveWindow;
            frame.remove();
            const retired = liveWindow.closed && liveDocument.defaultView === null &&
                frame.contentWindow === null;
            frame.sandbox = 'allow-scripts';
            document.body.append(frame);
            frame.removeAttribute('sandbox');
            valid && retired && frame.contentWindow !== liveWindow && frame.contentDocument === null;
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }

    #[test]
    fn iframe_exposes_the_committed_document_until_navigation_or_disconnection() {
        let mut engine = JsEngine::new(page(
            "<section id='wrapper'><iframe id='frame'></iframe></section>",
            "https://example.test/parent",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("frame").unwrap();
        let initialized = engine
            .eval(
                r#"
            const frame = document.getElementById('frame');
            const prototype = HTMLIFrameElement.prototype;
            let branded = false;
            try { prototype.getSVGDocument.call(document.createElement('object')); }
            catch (error) { branded = error instanceof TypeError; }
            branded && frame.contentWindow.document === frame.contentDocument &&
                frame.contentDocument.URL === 'about:blank' && frame.getSVGDocument() === null;
        "#,
            )
            .unwrap();
        assert_eq!(initialized.as_boolean(), Some(true));

        let origin = engine.origin().clone();
        let first = engine
            .take_initial_frame(node, 0)
            .unwrap()
            .unwrap()
            .document;
        engine.set_iframe_document(node, Some(&first));
        let pending = engine
            .eval(
                r#"
            const savedWindow = frame.contentWindow;
            const savedDocument = frame.contentDocument;
            frame.src = '/new';
            frame.srcdoc = '<p>pending</p>';
            savedWindow === frame.contentWindow && savedDocument === frame.contentDocument &&
                savedDocument.defaultView === savedWindow && savedDocument.URL === 'about:blank';
        "#,
            )
            .unwrap();
        assert_eq!(pending.as_boolean(), Some(true));

        let mut svg =
            donnatella_xml::parse(r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#).unwrap();
        svg.set_url(Some("https://example.test/child.svg".into()));
        svg.content_type = Some("image/svg+xml");
        let second = engine
            .create_window_document_realm(svg, None, false, None, first.window_proxy().cloned())
            .unwrap();
        engine.set_iframe_document(node, Some(&second));
        drop(first);
        let committed = engine
            .eval(
                r#"
            const liveSvg = frame.getSVGDocument();
            liveSvg === frame.contentDocument && liveSvg === savedWindow.document &&
                savedWindow === frame.contentWindow && savedDocument.defaultView === null;
        "#,
            )
            .unwrap();
        assert_eq!(committed.as_boolean(), Some(true));

        let foreign = engine
            .create_window_document_realm(
                page("<p>foreign</p>", "https://example.test:8443/child"),
                None,
                false,
                None,
                second.window_proxy().cloned(),
            )
            .unwrap();
        engine.set_iframe_document(node, Some(&foreign));
        drop(second);
        let across_origins = engine
            .eval(
                r#"
            savedWindow === frame.contentWindow && !savedWindow.closed &&
                frame.contentDocument === null && frame.getSVGDocument() === null;
        "#,
            )
            .unwrap();
        assert_eq!(across_origins.as_boolean(), Some(true));

        let reconnected = engine
            .eval(
                r#"
            const wrapper = document.getElementById('wrapper');
            wrapper.remove();
            const detached = frame.contentWindow === null && frame.contentDocument === null;
            document.body.append(wrapper);
            detached && frame.isConnected && frame.contentWindow !== savedWindow &&
                frame.contentDocument.URL === 'about:blank' && savedWindow.closed;
        "#,
            )
            .unwrap();
        assert_eq!(reconnected.as_boolean(), Some(true));
        let replacement = engine
            .create_window_document_realm(
                page("<p>replacement</p>", "about:blank"),
                None,
                false,
                Some(&origin),
                None,
            )
            .unwrap();
        engine.set_iframe_document(node, Some(&replacement));
        let replacement = engine
            .eval(
                r#"
            frame.contentWindow !== savedWindow && savedWindow.closed &&
                frame.contentWindow.document === frame.contentDocument;
        "#,
            )
            .unwrap();
        assert_eq!(replacement.as_boolean(), Some(true));
    }

    #[test]
    fn shared_context_restores_the_page_and_retains_child_timers() {
        let mut engine = JsEngine::new(page(
            "<input id='upload' type='file' required>",
            "https://example.test/parent",
        ))
        .unwrap();
        engine
            .eval(
                r#"
            const upload = document.getElementById('upload');
            const previousFiles = upload.files, previousValidity = upload.validity;
            const parentObserver = ResizeObserver;
            var place = 'parent';
        "#,
            )
            .unwrap();
        let child_origin = engine.origin().clone();
        let mut child = engine
            .create_document_realm(
                page("<div id='local'></div>", "about:blank"),
                None,
                false,
                Some(&child_origin),
            )
            .unwrap();
        engine.with_document(&mut child, |current| {
            assert!(current.origin().same_origin(&child_origin));
            current
                .eval("var place = 'child'; setTimeout(() => place += ' timer', 0);")
                .unwrap();
        });
        assert_eq!(engine.eval(r#"
            place === 'parent' && previousFiles === upload.files &&
            previousValidity === upload.validity && new ResizeObserver(() => {}) instanceof parentObserver;
        "#).unwrap().as_boolean(), Some(true));
        engine.with_document(&mut child, |current| {
            current.pump_timers().unwrap();
            assert_eq!(
                current
                    .eval("place === 'child timer'")
                    .unwrap()
                    .as_boolean(),
                Some(true)
            );
        });
        assert_eq!(
            engine.eval("place === 'parent'").unwrap().as_boolean(),
            Some(true)
        );
    }

    #[test]
    fn document_guard_restores_the_parent_on_unwind() {
        use std::panic::{AssertUnwindSafe, catch_unwind};

        let mut engine = JsEngine::new(page("<p></p>", "https://parent.test/")).unwrap();
        let host = engine.host.clone();
        let realm = engine.ctx.realm().clone();
        let mut child = engine
            .create_document_realm(page("<p></p>", "https://child.test/"), None, false, None)
            .unwrap();
        let child_host = child.host().clone();
        let result = catch_unwind(AssertUnwindSafe(|| {
            engine.with_document(&mut child, |_| {
                panic!("restore after an interrupted operation")
            });
        }));
        assert!(result.is_err());
        assert_eq!(engine.ctx.realm(), &realm);
        assert!(Rc::ptr_eq(&engine.host, &host));
        assert!(Rc::ptr_eq(child.host(), &child_host));
    }
}

#[cfg(test)]
mod object_tests {
    use crate::JsEngine;
    use boa_engine::{js_string, property::Attribute};

    fn page(markup: &str, url: &str) -> donnatella_dom::Document {
        let mut doc = donnatella_html::parse(markup);
        doc.set_url(Some(url.to_owned()));
        doc
    }

    fn svg_page(url: &str, mime: &'static str) -> donnatella_dom::Document {
        let mut doc =
            donnatella_xml::parse(r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#).unwrap();
        doc.set_url(Some(url.to_owned()));
        doc.content_type = Some(mime);
        doc
    }

    #[test]
    fn embed_get_svg_document_requires_a_live_same_origin_svg_response() {
        let mut engine = JsEngine::new(page(
            "<embed id='child' src='/graphic.svg' type='image/svg+xml'>",
            "https://example.test/",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
        let revision = engine.host.doc.borrow().embed_resource_revision(node);
        let generic_xml = engine
            .create_document_realm(
                svg_page("https://example.test/graphic.svg", "text/xml"),
                None,
                false,
                None,
            )
            .unwrap();
        engine.set_embed_document(node, revision, Some(&generic_xml));
        let interface = engine
            .eval(
                r#"
            const embed = document.getElementById('child');
            const get = HTMLEmbedElement.prototype.getSVGDocument;
            let branded = false;
            try { get.call(document.createElement('object')); }
            catch (error) { branded = error instanceof TypeError; }
            branded && !('contentDocument' in embed) && !('contentWindow' in embed) &&
                get.length === 0 && embed.getSVGDocument() === null;
        "#,
            )
            .unwrap();
        assert_eq!(interface.as_boolean(), Some(true));

        let opaque = engine
            .create_document_realm(
                svg_page("data:image/svg+xml,svg", "image/svg+xml"),
                None,
                false,
                None,
            )
            .unwrap();
        engine.set_embed_document(node, revision, Some(&opaque));
        assert_eq!(
            engine
                .eval("embed.getSVGDocument() === null")
                .unwrap()
                .as_boolean(),
            Some(true)
        );

        let svg = engine
            .create_document_realm(
                svg_page("https://example.test/graphic.svg", "image/svg+xml"),
                None,
                false,
                None,
            )
            .unwrap();
        engine.set_embed_document(node, revision, Some(&svg));
        engine.eval(r#"
            const retained = get.call(embed);
            var events = [];
            embed.onload = embed.onerror = event => {
                if (event instanceof Event && event.isTrusted && event.target === embed &&
                    embed.getSVGDocument() === retained && retained.documentElement.localName === 'svg') {
                    events.push(event.type);
                }
            };
        "#).unwrap();
        for kind in ["load", "error"] {
            engine
                .dispatch_ui_event(
                    node,
                    crate::UiEvent {
                        kind,
                        bubbles: false,
                        cancelable: false,
                    },
                )
                .unwrap();
        }
        let invalidated = engine
            .eval(
                r#"
            embed.src = '/replacement.svg';
            events.join(',') === 'load,error' && embed.getSVGDocument() === null &&
                retained.documentElement.localName === 'svg';
        "#,
            )
            .unwrap();
        assert_eq!(invalidated.as_boolean(), Some(true));
        engine.set_embed_document(node, revision, Some(&svg));
        assert_eq!(
            engine
                .eval("embed.getSVGDocument() === null")
                .unwrap()
                .as_boolean(),
            Some(true)
        );

        let revision = engine.host.doc.borrow().embed_resource_revision(node);
        engine.set_embed_document(node, revision, Some(&svg));
        let disconnected = engine
            .eval(
                r#"
            const parent = embed.parentNode;
            embed.remove();
            parent.append(embed);
            embed.isConnected && embed.getSVGDocument() === null;
        "#,
            )
            .unwrap();
        assert_eq!(disconnected.as_boolean(), Some(true));
    }

    #[test]
    fn object_get_svg_document_uses_committed_xml_type_and_document_identity() {
        let mut engine = JsEngine::new(page(
            "<object id='child' data='/child.svg' type='image/svg+xml'></object>",
            "https://example.test/",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
        let revision = engine.host.doc.borrow().object_resource_revision(node);
        let url = "https://example.test/child.svg";
        let generic_xml = engine
            .create_document_realm(svg_page(url, "application/xml"), None, false, None)
            .unwrap();
        engine.set_object_document(node, revision, Some(&generic_xml));
        let observation = engine.eval(r#"
            const object = document.getElementById('child');
            const method = HTMLObjectElement.prototype.getSVGDocument;
            let branded = false;
            try { method.call(document.createElement('div')); }
            catch (error) { branded = error instanceof TypeError; }
            branded && method.name === 'getSVGDocument' && method.length === 0 &&
                object.contentDocument.contentType === 'application/xml' && object.getSVGDocument() === null;
        "#).unwrap();
        assert_eq!(observation.as_boolean(), Some(true));

        let mut html = page("<svg></svg>", url);
        html.content_type = Some("image/svg+xml");
        let mislabeled_html = engine
            .create_document_realm(html, None, false, None)
            .unwrap();
        engine.set_object_document(node, revision, Some(&mislabeled_html));
        let observation = engine.eval("object.getSVGDocument() === null").unwrap();
        assert_eq!(observation.as_boolean(), Some(true));

        let mut svg = engine
            .create_document_realm(svg_page(url, "image/svg+xml"), None, false, None)
            .unwrap();
        engine.set_object_document(node, revision, Some(&svg));
        let observation = engine
            .eval(
                r#"
            const live = method.call(object);
            live.documentElement.setAttribute('id', 'modified');
            live === object.contentDocument && live === object.getSVGDocument();
        "#,
            )
            .unwrap();
        assert_eq!(observation.as_boolean(), Some(true));
        engine.with_document(&mut svg, |child| {
            let observation = child
                .eval(
                    r#"
                const edited = document.documentElement.id === 'modified';
                document.documentElement.remove();
                edited;
            "#,
                )
                .unwrap();
            assert_eq!(observation.as_boolean(), Some(true));
        });
        let observation = engine
            .eval("live === object.getSVGDocument() && live.documentElement === null")
            .unwrap();
        assert_eq!(observation.as_boolean(), Some(true));
        drop(svg);
        let observation = engine.eval("object.getSVGDocument() === null").unwrap();
        assert_eq!(observation.as_boolean(), Some(true));
    }

    #[test]
    fn object_window_retargets_without_giving_out_the_raw_global() {
        let mut engine = JsEngine::new(page(
            "<object id='embedded' name='initialName' data='/first'></object>",
            "https://example.test/",
        ))
        .unwrap();
        let node = engine
            .host
            .doc
            .borrow()
            .get_element_by_id("embedded")
            .unwrap();
        let revision = engine.host.doc.borrow().object_resource_revision(node);
        let mut first = engine
            .create_window_document_realm(
                page("<p>first</p>", "https://example.test/first"),
                None,
                false,
                None,
                None,
            )
            .unwrap();
        engine.with_document(&mut first, |child| {
            let result = child
                .eval(
                    r#"
                var hold = 1;
                this === globalThis && self === window && document.defaultView === window &&
                   window.hold === hold && window instanceof Window;
            "#,
                )
                .unwrap();
            assert_eq!(result.as_boolean(), Some(true));
        });
        engine.set_object_document(node, revision, Some(&first));
        let result = engine.eval(r#"
            const object = document.getElementById('embedded');
            const retained = object.contentWindow, readDocument = () => retained.document;
            const oldDoc = readDocument();
            Object.defineProperty(retained, 'receiver', {configurable: true, get() {return this}});
            const receiver = {};
            const descriptor = Object.getOwnPropertyDescriptor(retained, 'document');
            const initiallyNamed = retained.name === 'initialName' && window.initialName === retained;
            object.name = 'renamedAttribute';
            const retainedName = retained.name === 'initialName';
            retained.name = 'scriptName';
            initiallyNamed && retainedName && retained.receiver === retained &&
                Reflect.get(retained, 'receiver', receiver) === receiver &&
                length === 1 && frames[0] === retained &&
                retained === retained.globalThis && Object.getPrototypeOf(retained) === retained.Window.prototype &&
                !Reflect.preventExtensions(retained) && Object.isExtensible(retained) &&
                descriptor.value === oldDoc && descriptor.configurable;
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));

        let window = first.window_proxy().cloned();
        drop(first);
        let mut foreign = engine
            .create_window_document_realm(
                page("<p>foreign</p>", "https://example.test:8443/"),
                None,
                false,
                None,
                window,
            )
            .unwrap();
        engine.set_object_document(node, revision, Some(&foreign));
        let result = engine.eval(r#"
            const fails = action => {
              try { action(); return false; } catch (e) { return e.name === 'SecurityError'; }
            };
            retained === object.contentWindow && object.contentDocument === null &&
                length === 1 && frames[0] === retained &&
                retained.window === retained && !retained.closed && retained.then === undefined &&
                retained[Symbol.toStringTag] === undefined && Object.getPrototypeOf(retained) === null &&
                !Reflect.setPrototypeOf(retained, {}) &&
                fails(readDocument) && fails(() => 'document' in retained) &&
                fails(() => retained.document = 42) && fails(() => delete retained.document) &&
                fails(() => Object.getOwnPropertyDescriptor(retained, 'document')) &&
                fails(() => Reflect.defineProperty(retained, 'document', {configurable: true, value: 42})) &&
                !Reflect.ownKeys(retained).includes('document') &&
                oldDoc.URL === 'https://example.test/first' && oldDoc.defaultView === null;
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
        engine.with_document(&mut foreign, |child| {
            assert_eq!(
                child
                    .eval("window.document === document && this === window")
                    .unwrap()
                    .as_boolean(),
                Some(true)
            );
        });
        engine
            .eval(
                r#"
            const foreignLocation = retained.location;
            foreignLocation.href = '/via-href';
        "#,
            )
            .unwrap();
        engine.with_document(&mut foreign, |child| {
            assert_eq!(
                child.take_navigation_request(),
                Some(crate::NavigationRequest::Load {
                    url: "https://example.test/via-href".to_owned(),
                    replace: false,
                    initiator: None,
                })
            );
        });
        engine
            .eval("foreignLocation.replace('/via-replace')")
            .unwrap();
        engine.with_document(&mut foreign, |child| {
            assert_eq!(
                child.take_navigation_request(),
                Some(crate::NavigationRequest::Load {
                    url: "https://example.test/via-replace".to_owned(),
                    replace: true,
                    initiator: None,
                })
            );
        });
        let win = foreign.window_proxy().cloned();
        drop(foreign);
        let last = engine
            .create_window_document_realm(
                page("<p>settled</p>", "https://example.test/last"),
                None,
                false,
                None,
                win,
            )
            .unwrap();
        engine.set_object_document(node, revision, Some(&last));
        let result = engine.eval(r#"
            object.contentWindow === retained && retained.name === 'scriptName' &&
              retained.document.URL === 'https://example.test/last'
              && retained.document.defaultView === retained &&
                (() => {
                  try { foreignLocation.href = '/stale'; return false; }
                  catch (e) { return e.name === 'SecurityError'; }
                })();
        "#).unwrap();
        assert_eq!(result.as_boolean(), Some(true));
    }

    #[test]
    fn object_returns_the_live_document_until_its_resource_changes() {
        let mut engine = JsEngine::new(page(
            "<object id='child' data='/first'></object>",
            "https://example.test/",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
        let revision = engine.host.doc.borrow().object_resource_revision(node);
        let mut first = engine
            .create_document_realm(
                page("<p>first</p>", "https://example.test/first"),
                None,
                false,
                None,
            )
            .unwrap();
        engine.set_object_document(node, revision, Some(&first));
        let before = engine
            .eval(
                r#"
            const object = document.getElementById('child');
            const retained = object.contentDocument;
            retained.body.firstChild.textContent = 'edited';
            retained === object.contentDocument &&
                object.contentWindow.parent === window && object.contentWindow.frameElement === object;
        "#,
            )
            .unwrap();
        assert_eq!(before.as_boolean(), Some(true));
        engine.with_document(&mut first, |child| {
            let observation = child
                .eval("document.body.firstChild.textContent === 'edited'")
                .unwrap();
            assert_eq!(observation.as_boolean(), Some(true));
        });
        let changed = engine
            .eval(
                r#"
            object.data = '/second';
            object.contentDocument === null;
        "#,
            )
            .unwrap();
        assert_eq!(changed.as_boolean(), Some(true));
        let previous_revision = revision;
        let revision = engine.host.doc.borrow().object_resource_revision(node);
        let second = engine
            .create_document_realm(
                page("<p>second</p>", "https://example.test/second"),
                None,
                false,
                None,
            )
            .unwrap();
        engine.set_object_document(node, revision, Some(&second));
        engine.set_object_document(node, previous_revision, None);
        let replaced = engine
            .eval(r#"object.contentDocument.body.firstChild.textContent === 'second'"#)
            .unwrap();
        assert_eq!(replaced.as_boolean(), Some(true));
        drop(second);
        let retired = engine.eval("object.contentDocument === null").unwrap();
        assert_eq!(retired.as_boolean(), Some(true));
        drop(first);
        let remaining = engine
            .eval(
                r#"
                object.remove();
                object.contentDocument === null && retained.defaultView === null &&
                    retained.body.firstChild.textContent === 'edited';
            "#,
            )
            .unwrap();
        assert_eq!(remaining.as_boolean(), Some(true));
    }

    #[test]
    fn object_document_checks_the_callers_origin_and_inheritance() {
        let mut engine = JsEngine::new(page(
            "<object id='child' data='about:blank'></object>",
            "https://example.test/",
        ))
        .unwrap();
        let node = engine.host.doc.borrow().get_element_by_id("child").unwrap();
        let revision = engine.host.doc.borrow().object_resource_revision(node);
        let parent_origin = engine.origin().clone();
        let inherited = engine
            .create_document_realm(
                page("<p>blank</p>", "about:blank"),
                None,
                false,
                Some(&parent_origin),
            )
            .unwrap();
        engine.set_object_document(node, revision, Some(&inherited));
        let object = engine.eval(r#"document.getElementById('child')"#).unwrap();
        assert_eq!(
            engine
                .eval(r#"document.getElementById('child').contentDocument !== null"#)
                .unwrap()
                .as_boolean(),
            Some(true),
        );

        let svg = engine
            .create_document_realm(
                svg_page("https://example.test/child.svg", "image/svg+xml"),
                None,
                false,
                None,
            )
            .unwrap();
        engine.set_object_document(node, revision, Some(&svg));
        let mut cross_port = engine
            .create_document_realm(
                svg_page("https://example.test:8443/child.svg", "image/svg+xml"),
                None,
                false,
                None,
            )
            .unwrap();
        engine.with_document(&mut cross_port, |child| {
            // Rust supplies the test receiver so the accessor's origin check
            // is exercised even though the native method enters the parent's realm.
            child
                .ctx
                .register_global_property(js_string!("testObject"), object, Attribute::READONLY)
                .unwrap();
            let observation = child
                .eval("testObject.contentDocument === null && testObject.getSVGDocument() === null")
                .unwrap();
            assert_eq!(observation.as_boolean(), Some(true));
        });
        engine.set_object_document(node, revision, Some(&cross_port));
        engine.with_document(&mut cross_port, |child| {
            let observation = child
                .eval("testObject.contentDocument === null && testObject.getSVGDocument() === null")
                .unwrap();
            assert_eq!(observation.as_boolean(), Some(true));
        });
        assert_eq!(
            engine
                .eval(
                    r#"
                    const foreign = document.getElementById('child');
                    foreign.contentDocument === null && foreign.getSVGDocument() === null;
                "#
                )
                .unwrap()
                .as_boolean(),
            Some(true),
        );

        let sandbox = engine
            .create_document_realm(
                page("<p>sandboxed</p>", "about:blank"),
                None,
                true,
                Some(&parent_origin),
            )
            .unwrap();
        engine.set_object_document(node, revision, Some(&sandbox));
        assert_eq!(
            engine
                .eval(r#"document.getElementById('child').contentDocument === null"#)
                .unwrap()
                .as_boolean(),
            Some(true),
        );
    }
}
