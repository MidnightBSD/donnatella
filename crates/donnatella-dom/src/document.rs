//! The `Document`: arena owner plus tree mutation and query API.

use crate::node::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Failure detected before a cross-document subtree transfer changes either tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferError {
    InvalidRoot,
    DocumentNode,
    OwnedTemplateContent,
    OwnedShadowRoot,
    InvalidTopology,
    Capacity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveError {
    HierarchyRequest,
    NotFound,
}

/// The destination root and complete old-to-new ID mapping, including template contents.
#[derive(Debug)]
pub struct SubtreeTransfer {
    pub root: NodeId,
    pub nodes: BTreeMap<NodeId, NodeId>,
}

/// Settings captured when an HTML frame or iframe first connects to a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameInitialization {
    pub node: NodeId,
    pub connection_epoch: u64,
    pub src: Option<String>,
    pub srcdoc: Option<String>,
    pub sandbox: Option<String>,
    /// The first HTML base href observed at connection, before URL resolution.
    pub base_href: Option<String>,
    /// The document or inherited base used when resolving the authored href.
    pub fallback_base_url: Option<String>,
    pub base_encoding: &'static str,
}

#[derive(Clone, Debug, Default)]
struct FrameConnection {
    epoch: u64,
    initialization: FrameInitializationState,
    target_name: Option<String>,
}

#[derive(Clone, Debug, Default)]
enum FrameInitializationState {
    #[default]
    Unrecorded,
    Pending(FrameInitialization),
    Taken,
}

/// A DOM document. Owns every node in a flat arena; all access goes through
/// `NodeId` handles.
#[derive(Debug, Clone)]
pub struct Document {
    /// Effective response and head metadata policy, retained across clones.
    pub policy: crate::Policy,
    tree_version: u64,
    arena: Vec<Node>,
    legacy_isindex_inputs: std::collections::BTreeSet<NodeId>,
    activated_object_declarations: BTreeSet<NodeId>,
    defined_custom_elements: BTreeSet<NodeId>,
    custom_states: std::collections::BTreeMap<NodeId, BTreeSet<String>>,
    embedded_resource_revisions: BTreeMap<NodeId, u64>,
    stylesheet_revisions: BTreeMap<NodeId, u64>,
    stylesheet_rule_overrides: BTreeMap<NodeId, String>,
    track_stylesheet_associations: bool,
    preferred_stylesheet_set: std::sync::OnceLock<String>,
    selected_stylesheet_set: Option<String>,
    stylesheet_media_overrides: BTreeMap<NodeId, String>,
    frame_connections: BTreeMap<NodeId, FrameConnection>,
    changed_frame_names: BTreeSet<NodeId>,
    connected_navigable_containers: Vec<NodeId>,
    commandfor_revisions: BTreeMap<NodeId, u64>,
    popover_target_revisions: BTreeMap<NodeId, u64>,
    pub(crate) stopped_marquees: BTreeSet<NodeId>,
    pub(crate) text_track_nodes: BTreeSet<NodeId>,
    pub(crate) text_track_changes: Option<Vec<(NodeId, NodeId, bool)>>,
    pub(crate) mutations: Option<Vec<crate::Mutation>>,
    pub(crate) child_changes: Option<Vec<crate::ChildChange>>,
    pub(crate) text_track_modes: BTreeMap<NodeId, crate::TextTrackMode>,
    /// HTML template elements keep their contents in detached fragments.
    template_contents: BTreeMap<NodeId, NodeId>,
    pub(crate) pending_slot_changes: Vec<NodeId>,
    pub(crate) shadow_roots: BTreeMap<NodeId, crate::ShadowRoot>,
    pub(crate) shadow_hosts: BTreeMap<NodeId, NodeId>,
    pub(crate) manual_slot_nodes: BTreeMap<NodeId, Vec<NodeId>>,
    stylesheet_disabled_overrides: BTreeMap<NodeId, bool>,
    explicitly_enabled_stylesheet_links: BTreeSet<NodeId>,
    started_scripts: BTreeSet<NodeId>,
    nonce_overrides: BTreeMap<NodeId, String>,
    non_forced_async_scripts: BTreeSet<NodeId>,
    pub(crate) pending_toggle_tasks: VecDeque<(NodeId, bool, bool)>,
    pub(crate) open_dialogs: Vec<NodeId>,
    pub(crate) modal_dialogs: Vec<NodeId>,
    pub(crate) top_layer: Vec<NodeId>,
    pub(crate) open_popovers: Vec<crate::popover::OpenPopover>,
    pub(crate) open_select_picker: Option<NodeId>,
    pub(crate) textarea_values: BTreeMap<NodeId, crate::forms::TextareaValue>,
    pub(crate) text_selections: BTreeMap<NodeId, crate::text_selection::StoredTextSelection>,
    pub(crate) radio_inputs: BTreeSet<NodeId>,
    pub(crate) input_check_states: BTreeMap<NodeId, crate::forms::InputCheckState>,
    pub(crate) live_input_values: BTreeMap<NodeId, String>,
    pub(crate) canvas_placeholder_sizes: BTreeMap<NodeId, (u32, u32)>,
    pub(crate) image_submit_points: BTreeMap<NodeId, (i32, i32)>,
    pub(crate) user_edited_text_controls: BTreeSet<NodeId>,
    pub(crate) option_states: BTreeMap<NodeId, crate::selection::OptionState>,
    pub(crate) empty_selects: BTreeSet<NodeId>,
    pub(crate) selectedcontent_nodes: BTreeSet<NodeId>,
    pub(crate) selectedcontent_updates: BTreeSet<NodeId>,
    pub(crate) selectedcontent_snapshots: BTreeMap<NodeId, crate::selectedcontent::Snapshot>,
    pub(crate) selectedcontent_clone_sources: BTreeMap<NodeId, NodeId>,
    pub(crate) parsing_selectedcontent: bool,
    pub(crate) output_states: BTreeMap<NodeId, crate::forms::OutputState>,
    pub(crate) custom_form_errors: BTreeMap<NodeId, String>,
    pub(crate) parser_form_owners: BTreeMap<NodeId, NodeId>,
    pub(crate) past_form_names: BTreeMap<NodeId, Vec<(String, NodeId)>>,
    pub(crate) selected_files: BTreeMap<NodeId, std::sync::Arc<[crate::FormFile]>>,
    pub(crate) dialog_return_values: std::collections::HashMap<NodeId, String>,
    pub quirks_mode: QuirksMode,
    /// Whether this document was parsed as XML rather than HTML.
    pub is_xml: bool,
    pub content_type: Option<&'static str>,
    pub character_encoding: &'static str,
    /// Enable legacy behavior for HTML4 and XHTML 1.0 Transitional/Frameset documents.
    pub legacy_html_compatibility: bool,
    /// Margin attributes on a frame or iframe containing this document.
    /// Used only as fallback page-margin presentational hints.
    pub container_frame_margin_width: Option<String>,
    pub container_frame_margin_height: Option<String>,
    /// URL the document was loaded from, if any (used for relative links,
    /// CSS `url()` resolution and the JS `document.URL` property).
    pub url: Option<String>,
    pub(crate) fragment_target: Option<NodeId>,
    pointer_active: Option<NodeId>,
    pointer_hover: [Option<NodeId>; 2],
    /// Inherited fallback base for an inline child document such as iframe srcdoc.
    pub inherited_base_url: Option<String>,
    // Preserve the active base's resolution context when the document URL changes.
    frozen_base: Option<(NodeId, String)>,
    referrer: Option<std::sync::Arc<ReferrerMetadata>>,
    /// Whether scripting is enabled (affects `<noscript>` parsing and the
    /// `document` object exposed to ECMAScript).
    pub scripting_enabled: bool,
}

#[derive(Debug)]
struct ReferrerMetadata {
    policy: Option<String>,
    inherited_url: Option<String>,
}

fn attribute_matches_qualified_name(attribute: &Attribute, name: &str, folded: &str) -> bool {
    match attribute.prefix.as_deref() {
        Some(prefix) => name.strip_prefix(prefix).and_then(|tail| tail.strip_prefix(':')) == Some(attribute.name.as_str()),
        None => attribute.name == folded || attribute.name == name,
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    /// Snapshot parsers can finish building the tree before the response
    /// policy is available. Live parsers also hide nonces on insertion.
    pub fn set_policy(&mut self, policy: crate::Policy) {
        self.policy = policy;
        if self.policy.hides_nonces() {
            for node in self.shadow_including_elements() {
                self.hide_nonce(node);
            }
        }
    }

    pub fn apply_meta_policy(&mut self) {
        for node in self.get_elements_by_tag_name("meta") {
            if !self.is_html_element(node, "meta")
                || !self.parent(node).is_some_and(|p| self.is_html_element(p, "head"))
                || !self.content_attribute(node, "http-equiv")
                    .is_some_and(|v| v.eq_ignore_ascii_case("content-security-policy"))
            {
                continue;
            }
            if let Some(content) = self.content_attribute(node, "content").map(str::to_owned) {
                self.policy.add_meta(&content);
            }
        }
    }

    /// Store the response policy and, for srcdoc, its containing document URL.
    pub fn set_referrer_metadata(&mut self, policy: Option<String>, inherited_url: Option<String>) {
        self.referrer = (policy.is_some() || inherited_url.is_some())
            .then(|| std::sync::Arc::new(ReferrerMetadata { policy, inherited_url }));
    }

    pub fn referrer_policy(&self) -> Option<&str> {
        self.referrer.as_ref()?.policy.as_deref()
    }

    pub fn inherited_referrer_url(&self) -> Option<&str> {
        self.referrer.as_ref()?.inherited_url.as_deref()
    }

    /// Record that a custom element was upgraded by its definition.
    pub fn set_custom_element_defined(&mut self, node: NodeId) {
        self.defined_custom_elements.insert(node);
    }

    /// What `:defined` matches: built-in elements, and upgraded custom ones.
    pub fn is_defined_element(&self, node: NodeId) -> bool {
        let custom = self.element_name(node).is_some_and(|name| name.contains('-'));
        !custom || self.defined_custom_elements.contains(&node)
    }

    /// The states a custom element has set through its internals.
    pub fn set_custom_states(&mut self, node: NodeId, states: BTreeSet<String>) {
        if states.is_empty() {
            self.custom_states.remove(&node);
        } else {
            self.custom_states.insert(node, states);
        }
    }

    /// What `:state(name)` matches.
    pub fn has_custom_state(&self, node: NodeId, name: &str) -> bool {
        self.custom_states.get(&node).is_some_and(|states| states.contains(name))
    }

    /// Create a document with a single document node at index 0.
    pub fn new() -> Self {
        Document {
            arena: vec![Node {
                kind: NodeKind::Document,
                parent: None,
                children: Vec::new(),
            }],
            legacy_isindex_inputs: std::collections::BTreeSet::new(),
            activated_object_declarations: BTreeSet::new(),
            defined_custom_elements: BTreeSet::new(),
            custom_states: Default::default(),
            tree_version: 0,
            embedded_resource_revisions: BTreeMap::new(),
            stylesheet_revisions: BTreeMap::new(),
            stylesheet_rule_overrides: BTreeMap::new(),
            track_stylesheet_associations: false,
            preferred_stylesheet_set: std::sync::OnceLock::new(),
            selected_stylesheet_set: None,
            stylesheet_media_overrides: BTreeMap::new(),
            frame_connections: BTreeMap::new(),
            changed_frame_names: BTreeSet::new(),
            connected_navigable_containers: Vec::new(),
            commandfor_revisions: BTreeMap::new(),
            popover_target_revisions: BTreeMap::new(),
            stopped_marquees: BTreeSet::new(),
            text_track_nodes: BTreeSet::new(),
            text_track_changes: None,
            mutations: None,
            child_changes: None,
            text_track_modes: BTreeMap::new(),
            template_contents: BTreeMap::new(),
            pending_slot_changes: Vec::new(),
            shadow_roots: BTreeMap::new(),
            shadow_hosts: BTreeMap::new(),
            manual_slot_nodes: BTreeMap::new(),
            stylesheet_disabled_overrides: BTreeMap::new(),
            explicitly_enabled_stylesheet_links: BTreeSet::new(),
            started_scripts: BTreeSet::new(),
            nonce_overrides: BTreeMap::new(),
            non_forced_async_scripts: BTreeSet::new(),
            pending_toggle_tasks: VecDeque::new(),
            open_dialogs: Vec::new(),
            modal_dialogs: Vec::new(),
            top_layer: Vec::new(),
            open_popovers: Vec::new(),
            open_select_picker: None,
            textarea_values: BTreeMap::new(),
            text_selections: BTreeMap::new(),
            radio_inputs: BTreeSet::new(),
            input_check_states: BTreeMap::new(),
            live_input_values: BTreeMap::new(),
            canvas_placeholder_sizes: BTreeMap::new(),
            image_submit_points: BTreeMap::new(),
            user_edited_text_controls: BTreeSet::new(),
            option_states: BTreeMap::new(),
            empty_selects: BTreeSet::new(),
            selectedcontent_nodes: BTreeSet::new(),
            selectedcontent_updates: BTreeSet::new(),
            selectedcontent_snapshots: BTreeMap::new(),
            selectedcontent_clone_sources: BTreeMap::new(),
            parsing_selectedcontent: false,
            output_states: BTreeMap::new(),
            custom_form_errors: BTreeMap::new(),
            parser_form_owners: BTreeMap::new(),
            past_form_names: BTreeMap::new(),
            selected_files: BTreeMap::new(),
            dialog_return_values: std::collections::HashMap::new(),
            quirks_mode: QuirksMode::NoQuirks,
            is_xml: false,
            content_type: None,
            character_encoding: "UTF-8",
            legacy_html_compatibility: false,
            container_frame_margin_width: None,
            container_frame_margin_height: None,
            url: None,
            fragment_target: None,
            pointer_active: None,
            pointer_hover: [None; 2],
            inherited_base_url: None,
            frozen_base: None,
            referrer: None,
            policy: Default::default(),
            scripting_enabled: true,
        }
    }

    fn supports_legacy_objects(&self) -> bool {
        self.legacy_html_compatibility || self.content_type == Some("application/xhtml+xml")
    }

    /// Base reference for resources of an HTML4 or XHTML object.
    pub fn legacy_object_codebase(&self, node: NodeId) -> Option<&str> {
        if self.supports_legacy_objects() && self.is_html_element(node, "object") {
            return self.content_attribute(node, "codebase");
        }
        None
    }

    /// Authored text to paint while a legacy object's data is being loaded.
    pub fn legacy_object_standby(&self, node: NodeId) -> Option<&str> {
        if !self.supports_legacy_objects() || !self.is_html_element(node, "object") {
            return None;
        }
        self.content_attribute(node, "standby").filter(|value| !value.trim().is_empty())
    }

    /// Whether a legacy object explicitly specifies its implementation.
    pub fn legacy_object_has_classid(&self, node: NodeId) -> bool {
        self.supports_legacy_objects() && self.is_html_element(node, "object")
            && self.content_attribute(node, "classid").is_some_and(|value| !value.trim().is_empty())
    }

    /// Whether an element declares a legacy object in this document.
    pub fn is_legacy_object_declaration(&self, node: NodeId) -> bool {
        self.supports_legacy_objects()
            && self.is_live_node(node)
            && self.is_html_element(node, "object")
            && self.content_attribute(node, "declare").is_some()
    }

    /// Whether a legacy object is a declaration waiting for a reference.
    pub fn is_dormant_object_declaration(&self, node: NodeId) -> bool {
        self.is_legacy_object_declaration(node) && !self.activated_object_declarations.contains(&node)
    }

    /// Check the node and its containing ancestors for a declaration
    /// whose representation and fallback are both dormant.
    pub fn in_dormant_object_declaration(&self, node: NodeId) -> bool {
        self.supports_legacy_objects()
            && self.is_live_node(node)
            && std::iter::successors(Some(node), |&node| {
                self.flat_parent(node)
                    .or_else(|| self.parent(node))
                    .or_else(|| self.shadow_host(node))
            })
            .any(|node| self.is_dormant_object_declaration(node))
    }

    /// Instantiate a referenced legacy declaration in this document without
    /// changing its markup. Accepts repeated references to the same object.
    pub fn activate_object_declaration(&mut self, node: NodeId) -> bool {
        if !self.is_legacy_object_declaration(node)
            || !self.content_attribute(node, "id").is_some_and(|id| !id.is_empty())
            || !self.is_connected(node)
        {
            return false;
        }
        self.activated_object_declarations.insert(node);
        true
    }

    pub fn is_legacy_xhtml_isindex(&self, node: NodeId) -> bool {
        self.is_xml && self.legacy_html_compatibility && self.is_html_element(node, "isindex")
    }

    /// Mark a text input generated by the legacy isindex parser.
    pub fn mark_legacy_isindex(&mut self, node: NodeId) {
        self.legacy_isindex_inputs.insert(node);
    }

    pub fn is_legacy_isindex(&self, node: NodeId) -> bool {
        self.legacy_isindex_inputs.contains(&node)
    }

    // ---- arena access -----------------------------------------------------

    pub fn node(&self, id: NodeId) -> &Node {
        &self.arena[id as usize]
    }

    /// Counts changes to the tree and its attributes, so live collections can
    /// keep their members until something changes.
    pub fn tree_version(&self) -> u64 {
        self.tree_version
    }

    pub(crate) fn touch_tree(&mut self) {
        self.tree_version = self.tree_version.wrapping_add(1);
    }

    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.touch_tree();
        &mut self.arena[id as usize]
    }

    pub fn kind(&self, id: NodeId) -> &NodeKind {
        &self.arena[id as usize].kind
    }

    pub fn node_count(&self) -> usize {
        self.arena.len()
    }

    /// Whether this ID identifies a node still owned by this document.
    pub fn is_live_node(&self, id: NodeId) -> bool {
        self.arena.get(id as usize).is_some_and(|node| !matches!(node.kind, NodeKind::Transferred))
    }

    /// Mutation generation of a button's commandfor content attribute.
    pub fn commandfor_revision(&self, node: NodeId) -> u64 {
        self.commandfor_revisions.get(&node).copied().unwrap_or_default()
    }

    pub fn popover_target_revision(&self, node: NodeId) -> u64 {
        self.popover_target_revisions.get(&node).copied().unwrap_or_default()
    }

    fn reflected_target_changed(&mut self, node: NodeId, attribute: &str) {
        if attribute == "commandfor" {
            self.bump_commandfor_revision(node);
        } else if attribute == "popovertarget" {
            let revision = self.popover_target_revisions.entry(node).or_default();
            *revision = revision.wrapping_add(1);
        }
    }

    fn bump_commandfor_revision(&mut self, node: NodeId) {
        if self.is_html_element(node, "button") {
            let revision = self.commandfor_revisions.entry(node).or_default();
            *revision = revision.wrapping_add(1);
        }
    }

    /// Generation of a stylesheet association and its source in this document.
    pub fn stylesheet_revision(&self, node: NodeId) -> u64 {
        self.stylesheet_revisions.get(&node).copied().unwrap_or_default()
    }

    pub fn stylesheet_rule_override(&self, node: NodeId) -> Option<&str> {
        self.stylesheet_rule_overrides.get(&node).map(String::as_str)
    }

    pub fn set_stylesheet_rule_override(&mut self, node: NodeId, css: String) {
        self.stylesheet_rule_overrides.insert(node, css);
    }

    fn bump_stylesheet_revision(&mut self, node: NodeId) {
        self.stylesheet_rule_overrides.remove(&node);
        if let Some(revision) = self.stylesheet_revisions.get_mut(&node) {
            *revision = revision.wrapping_add(1);
            self.stylesheet_disabled_overrides.remove(&node);
            self.stylesheet_media_overrides.remove(&node);
        }
    }

    /// Start processing associations in lifecycle order for a live document.
    pub fn start_stylesheet_associations(&mut self) -> bool {
        !std::mem::replace(&mut self.track_stylesheet_associations, true)
    }

    pub fn preferred_stylesheet_set(&self) -> Option<&str> {
        self.preferred_stylesheet_set.get().map(String::as_str)
    }

    pub fn selected_stylesheet_set(&self) -> Option<&str> {
        self.selected_stylesheet_set.as_deref()
    }

    pub fn active_stylesheet_set(&self) -> Option<&str> {
        self.selected_stylesheet_set().or_else(|| self.preferred_stylesheet_set())
    }

    /// Set the document's user-selected title, or return to its preferred set.
    pub fn set_selected_stylesheet_set(&mut self, title: Option<String>) -> bool {
        let title = title.filter(|title| !title.is_empty());
        if self.selected_stylesheet_set == title {
            return false;
        }
        self.selected_stylesheet_set = title;
        true
    }

    /// Initialize a new document's preferred set before sheets associate.
    pub fn initialize_preferred_stylesheet_set(&mut self, title: Option<String>) {
        if let Some(title) = title.filter(|title| !title.is_empty()) {
            self.preferred_stylesheet_set = std::sync::OnceLock::from(title);
        }
    }

    /// The first eligible associated sheet establishes the preferred set.
    pub fn record_preferred_stylesheet(&self, title: &str) -> bool {
        self.track_stylesheet_associations
            && self.preferred_stylesheet_set().is_none()
            && !title.is_empty()
            && self.preferred_stylesheet_set.set(title.to_owned()).is_ok()
    }

    pub(crate) fn record_inline_stylesheet_association(&self, node: NodeId) {
        if self.track_stylesheet_associations
            && self.preferred_stylesheet_set().is_none()
            && self.is_css_style_element(node)
            && self.tree_root(node) == DOCUMENT_NODE
        {
            if let Some(title) = self.content_attribute(node, "title") {
                self.record_preferred_stylesheet(title);
            }
        }
    }

    /// The query text currently used by an associated stylesheet.
    pub fn stylesheet_media(&self, node: NodeId) -> &str {
        self.stylesheet_media_with_default(node, self.content_attribute(node, "media").unwrap_or_default())
    }

    /// Apply a CSSOM media override to the sheet owner's declared media.
    pub fn stylesheet_media_with_default<'a>(&'a self, node: NodeId, declared: &'a str) -> &'a str {
        self.stylesheet_media_overrides.get(&node).map_or(declared, String::as_str)
    }

    pub fn stylesheet_processing_instruction_data(&self, node: NodeId) -> Option<&str> {
        match self.kind(node) {
            NodeKind::ProcessingInstruction { target, data } if target == "xml-stylesheet" => Some(data),
            _ => None,
        }
    }

    /// Document children before the first element.
    pub fn prolog(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.children(DOCUMENT_NODE).iter().copied().take_while(|&node| !self.is_element(node))
    }

    fn stylesheet_prolog_nodes(&self) -> Vec<NodeId> {
        self.prolog().filter(|&node| self.stylesheet_processing_instruction_data(node).is_some()).collect()
    }

    fn update_stylesheet_prolog(&mut self, previous: &[NodeId]) {
        let current = self.stylesheet_prolog_nodes();
        for node in previous.iter().copied().filter(|node| !current.contains(node))
            .chain(current.iter().copied().filter(|node| !previous.contains(node)))
        {
            self.bump_stylesheet_revision(node);
        }
    }

    /// CSSOM updates the sheet's media queries without changing its owner's attribute.
    pub fn set_stylesheet_media(&mut self, node: NodeId, text: String) {
        self.stylesheet_media_overrides.insert(node, text);
    }

    fn stylesheet_text_changed(&mut self, parent: NodeId, child: NodeId) {
        if self.is_css_style_element(parent)
            && matches!(self.kind(child), NodeKind::Text { .. } | NodeKind::Cdata { .. })
        {
            self.bump_stylesheet_revision(parent);
            self.record_inline_stylesheet_association(parent);
        }
    }

    /// Generation of an object resource and its connection to this document.
    pub fn object_resource_revision(&self, node: NodeId) -> u64 {
        self.embedded_resource_revision(node, "object")
    }

    /// Generation of an embed resource and its connection to this document.
    pub fn embed_resource_revision(&self, node: NodeId) -> u64 {
        self.embedded_resource_revision(node, "embed")
    }

    /// Whether an HTML embed has no resource attributes or is inside a
    /// replaced element whose fallback cannot activate it.
    pub fn embed_represents_nothing(&self, node: NodeId) -> bool {
        (!self.has_attribute(node, "src") && !self.has_attribute(node, "type"))
            || std::iter::successors(self.flat_parent(node), |&id| self.flat_parent(id))
                .any(|id| ["audio", "video", "embed"].iter().any(|tag| self.is_html_element(id, tag)))
    }

    fn embedded_resource_revision(&self, node: NodeId, tag: &str) -> u64 {
        self.embedded_resource_revisions.get(&node).copied()
            .filter(|_| self.is_html_element(node, tag)).unwrap_or_default()
    }

    fn bump_embedded_resource_revision(&mut self, node: NodeId) {
        if let Some(revision) = self.embedded_resource_revisions.get_mut(&node) {
            *revision = revision.wrapping_add(1);
        }
    }

    fn embedded_resource_attribute_changed(&mut self, node: NodeId, name: &str) {
        if name == "type" || name == "data" && self.is_html_element(node, "object")
            || name == "src" && self.is_html_element(node, "embed")
            || matches!(name, "codebase" | "classid") && self.supports_legacy_objects() && self.is_html_element(node, "object")
        {
            self.bump_embedded_resource_revision(node);
        }
    }

    /// Connection generation of an HTML frame or iframe, independent of navigation.
    pub fn frame_connection_epoch(&self, node: NodeId) -> u64 {
        self.frame_connections.get(&node).map_or(0, |connection| connection.epoch)
    }

    /// The name of the current frame connection, which can differ from the
    /// element's attribute after a script assigns to its Window.name.
    pub fn frame_target_name(&self, node: NodeId) -> Option<&str> {
        self.frame_connections.get(&node)?.target_name.as_deref()
    }

    pub fn set_frame_target_name(&mut self, node: NodeId, name: String) -> bool {
        let Some(current) = self.frame_connections.get_mut(&node)
            .and_then(|connection| connection.target_name.as_mut()) else { return false };
        if *current == name {
            return false;
        }
        *current = name;
        self.changed_frame_names.insert(node);
        true
    }

    /// Coalesce live target name changes before publishing them to the frontend.
    pub fn take_frame_name_changes(&mut self) -> BTreeMap<NodeId, (u64, Option<String>)> {
        std::mem::take(&mut self.changed_frame_names).into_iter().map(|node| {
            let current = self.frame_target_name(node).map(str::to_owned);
            (node, (self.frame_connection_epoch(node), current))
        }).collect()
    }

    fn frame_name_attribute_changed(&mut self, node: NodeId, attribute: &str) {
        if attribute == "name" && self.frame_target_name(node).is_some() {
            let name = self.content_attribute(node, "name").unwrap_or_default().to_owned();
            self.set_frame_target_name(node, name);
        }
    }

    /// Connection generation of an iframe.
    pub fn iframe_connection_epoch(&self, node: NodeId) -> u64 {
        self.frame_connection_epoch(node)
    }

    /// Whether the arena node is an HTML frame or iframe.
    pub fn is_frame_element(&self, node: NodeId) -> bool {
        self.is_live_node(node) && self.element_namespace(node) == Some(&Namespace::Html)
            && matches!(self.element_name(node), Some("frame" | "iframe"))
    }

    /// Potential child browsing-context containers in connection order.
    pub fn document_tree_navigable_containers(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.connected_navigable_containers.iter().copied()
            .filter(|&node| self.tree_root(node) == DOCUMENT_NODE)
    }

    pub(crate) fn record_navigable_container_connection(&mut self, node: NodeId) {
        if matches!(self.element_name(node), Some("frame" | "iframe" | "object" | "embed"))
            && self.element_namespace(node) == Some(&Namespace::Html)
            && self.is_connected(node)
        {
            self.connected_navigable_containers.push(node);
        }
    }

    /// Complete parser-created frame records after the document URL is assigned.
    pub fn bootstrap_frame_initializations(&mut self) {
        let fallback = self.inherited_base_url.as_ref().or(self.url.as_ref());
        let mut unrecorded = Vec::new();
        for (&node, connection) in &mut self.frame_connections {
            match &mut connection.initialization {
                FrameInitializationState::Unrecorded => unrecorded.push(node),
                FrameInitializationState::Pending(initialization) => {
                    if initialization.fallback_base_url.is_none() {
                        initialization.fallback_base_url = fallback.cloned();
                    }
                }
                FrameInitializationState::Taken => {}
            }
        }
        for node in unrecorded {
            self.record_frame_initialization(node);
        }
    }

    /// Claim the initialization for the current connection once.
    pub fn take_frame_initialization(&mut self, node: NodeId) -> Option<FrameInitialization> {
        let connection = self.frame_connections.get_mut(&node)?;
        if matches!(connection.initialization, FrameInitializationState::Pending(_)) {
            let state = std::mem::replace(&mut connection.initialization, FrameInitializationState::Taken);
            if let FrameInitializationState::Pending(initialization) = state {
                return Some(initialization);
            }
        }
        None
    }

    pub(crate) fn record_frame_initialization(&mut self, node: NodeId) {
        let Some(connection) = self.frame_connections.get(&node) else { return };
        if !matches!(connection.initialization, FrameInitializationState::Unrecorded) || !self.is_connected(node) {
            return;
        }
        let iframe = self.is_html_element(node, "iframe");
        let initialization = FrameInitialization {
            node,
            connection_epoch: connection.epoch,
            src: self.content_attribute(node, "src").map(str::to_owned),
            srcdoc: iframe
                .then(|| self.content_attribute(node, "srcdoc").map(str::to_owned))
                .flatten(),
            sandbox: iframe
                .then(|| self.content_attribute(node, "sandbox").map(str::to_owned))
                .flatten(),
            base_href: self.first_base_href().map(|(_, href)| href.to_owned()),
            fallback_base_url: self.frozen_base_fallback().map(str::to_owned)
                .or_else(|| self.inherited_base_url.clone()).or_else(|| self.url.clone()),
            base_encoding: self.character_encoding,
        };
        let name = self.content_attribute(node, "name").unwrap_or_default().to_owned();
        let connection = self.frame_connections.get_mut(&node).unwrap();
        connection.initialization = FrameInitializationState::Pending(initialization);
        connection.target_name = Some(name);
    }

    /// Assigning the nonce IDL property does not expose its value as an attribute.
    pub fn nonce(&self, node: NodeId) -> Option<&str> {
        self.nonce_overrides.get(&node).map(String::as_str)
            .or_else(|| self.content_attribute(node, "nonce"))
    }

    pub fn set_nonce(&mut self, node: NodeId, value: String) {
        self.nonce_overrides.insert(node, value);
    }

    /// Empty the content attribute before selectors, serialization and DOM
    /// access can observe its value. Preserve any earlier IDL assignment.
    pub(crate) fn hide_nonce(&mut self, node: NodeId) {
        if !self.policy.hides_nonces()
            || !self.content_attribute(node, "nonce").is_some_and(|value| !value.is_empty())
            || !matches!(self.element_namespace(node), Some(Namespace::Html | Namespace::Svg | Namespace::MathMl))
            || self.shadow_including_root(node) != DOCUMENT_NODE
        {
            return;
        }
        let nonce = self.nonce(node).unwrap_or_default().to_owned();
        self.set_attribute_ns(node, Attribute {
            name: "nonce".into(), namespace: None, prefix: None, value: String::new(),
        });
        self.set_nonce(node, nonce);
    }

    /// Whether the script has been prepared already or was parsed inert.
    pub fn script_already_started(&self, node: NodeId) -> bool {
        self.started_scripts.contains(&node)
    }

    pub fn mark_script_started(&mut self, node: NodeId) {
        self.started_scripts.insert(node);
    }

    /// DOM-created scripts are async until their force-async flag is cleared.
    pub fn script_force_async(&self, node: NodeId) -> bool {
        !self.non_forced_async_scripts.contains(&node)
    }

    pub fn clear_script_force_async(&mut self, node: NodeId) {
        self.non_forced_async_scripts.insert(node);
    }

    pub fn set_script_force_async(&mut self, node: NodeId) {
        self.non_forced_async_scripts.remove(&node);
    }

    // ---- node creation (detached until inserted) ---------------------------

    fn alloc(&mut self, kind: NodeKind) -> NodeId {
        let id = self.arena.len() as NodeId;
        self.arena.push(Node {
            kind,
            parent: None,
            children: Vec::new(),
        });
        if self.is_html_element(id, "object") || self.is_html_element(id, "embed") {
            self.embedded_resource_revisions.insert(id, 0);
        }
        if self.is_style_element(id) || self.is_html_element(id, "link")
            || self.stylesheet_processing_instruction_data(id).is_some()
        {
            self.stylesheet_revisions.insert(id, 0);
        }
        if self.is_frame_element(id) {
            self.frame_connections.insert(id, FrameConnection::default());
        }
        if self.is_html_element(id, "selectedcontent") {
            self.selectedcontent_nodes.insert(id);
        }
        if self.is_html_element(id, "track") {
            self.text_track_nodes.insert(id);
        }
        if self.is_input_type(id, "radio") {
            self.radio_inputs.insert(id);
        }
        id
    }

    pub fn create_element(&mut self, name: &str, namespace: Namespace) -> NodeId {
        self.create_element_with_prefix(name, namespace, None)
    }

    pub fn create_element_with_prefix(&mut self, name: &str, namespace: Namespace, prefix: Option<String>) -> NodeId {
        let id = self.alloc(NodeKind::Element {
            name: name.to_string(),
            prefix,
            namespace: namespace.clone(),
            attributes: Vec::new(),
            self_closing: false,
        });
        if namespace == Namespace::Html && name.eq_ignore_ascii_case("template") {
            let content = self.create_document_fragment();
            self.template_contents.insert(id, content);
        }
        id
    }

    /// Create a detached `DocumentFragment` node.
    pub fn create_document_fragment(&mut self) -> NodeId {
        self.alloc(NodeKind::Element {
            name: "#document-fragment".to_string(),
            prefix: None,
            namespace: Namespace::Html,
            attributes: Vec::new(),
            self_closing: false,
        })
    }

    /// Create an additional detached Document node in this arena. Used for
    /// inert documents whose nodes must still share the owning host arena.
    pub fn create_document_node(&mut self) -> NodeId {
        self.alloc(NodeKind::Document)
    }

    /// Whether `id` is a Document node, including detached inert documents.
    pub fn is_document_node(&self, id: NodeId) -> bool {
        self.arena.get(id as usize).is_some_and(|node| matches!(node.kind, NodeKind::Document))
    }

    /// The detached content fragment belonging to an HTML `<template>`.
    pub fn template_content(&self, id: NodeId) -> Option<NodeId> {
        self.template_contents.get(&id).copied()
    }

    /// The template element whose contents `id` is.
    pub fn template_host(&self, id: NodeId) -> Option<NodeId> {
        self.template_contents.iter().find_map(|(&host, &content)| (content == id).then_some(host))
    }

    /// Return whether `id` is the engine's DocumentFragment node.
    pub fn is_document_fragment(&self, id: NodeId) -> bool {
        matches!(self.kind(id), NodeKind::Element { name, .. } if name == "#document-fragment")
    }

    /// The insertion target for children authored on an HTML template.
    pub fn child_container(&self, id: NodeId) -> NodeId {
        self.template_content(id).unwrap_or(id)
    }

    pub fn create_text(&mut self, data: &str) -> NodeId {
        self.alloc(NodeKind::Text {
            data: data.to_string(),
        })
    }

    pub fn create_cdata(&mut self, data: &str) -> NodeId {
        self.alloc(NodeKind::Cdata { data: data.to_owned() })
    }

    pub fn create_comment(&mut self, data: &str) -> NodeId {
        self.alloc(NodeKind::Comment {
            data: data.to_string(),
        })
    }

    pub fn create_doctype(
        &mut self,
        name: &str,
        public_id: Option<String>,
        system_id: Option<String>,
        force_quirks: bool,
    ) -> NodeId {
        self.alloc(NodeKind::Doctype {
            name: name.to_string(),
            public_id,
            system_id,
            force_quirks,
        })
    }

    pub fn create_processing_instruction(&mut self, target: &str, data: &str) -> NodeId {
        self.alloc(NodeKind::ProcessingInstruction {
            target: target.to_string(),
            data: data.to_string(),
        })
    }

    // ---- tree mutation ------------------------------------------------------

    /// Detach `child` from its current parent, if any.
    pub fn detach(&mut self, child: NodeId) {
        let radios = self.radio_groups_before_tree_change(child);
        self.detach_node(child, true, false);
        self.reconcile_radio_groups(radios);
    }

    fn detach_node(&mut self, child: NodeId, update_selection: bool, suppress_observers: bool) {
        self.touch_tree();
        assert!(self.is_live_node(child), "cannot detach an invalid or transferred node");
        let select = update_selection.then(|| self.select_affected_by_option_subtree(child)).flatten();
        if let Some(p) = self.arena[child as usize].parent {
            let previous_prolog = (p == DOCUMENT_NODE && self.is_element(child))
                .then(|| self.stylesheet_prolog_nodes());
            if (!self.embedded_resource_revisions.is_empty() || !self.frame_connections.is_empty())
                && self.is_connected(child)
            {
                let resources: Vec<_> = self.embedded_resource_revisions.keys().copied()
                    .filter(|&node| self.is_shadow_including_descendant(node, child)).collect();
                for node in resources { self.bump_embedded_resource_revision(node); }
                let frames: Vec<_> = self.frame_connections.keys().copied()
                    .filter(|&node| self.is_shadow_including_descendant(node, child)).collect();
                for frame in frames {
                    let connection = self.frame_connections.get_mut(&frame).unwrap();
                    connection.epoch = connection.epoch.wrapping_add(1);
                    connection.initialization = FrameInitializationState::Unrecorded;
                    connection.target_name = None;
                    self.changed_frame_names.insert(frame);
                }
            }
            if !self.stylesheet_revisions.is_empty() && self.is_connected(child) {
                let sheets: Vec<_> = self.stylesheet_revisions.keys().copied()
                    .filter(|&node| self.is_shadow_including_descendant(node, child)).collect();
                for node in sheets {
                    self.bump_stylesheet_revision(node);
                }
            }
            self.stylesheet_text_changed(p, child);
            self.record_text_track_change(p, child, false);
            let slots = self.snapshot_slot_tree_change(child, [p]);
            self.reset_split_parser_form_owners(child);
            if !suppress_observers {
                self.log_child(p, child, false);
            }
            if let Some(pos) = self.arena[p as usize].children.iter().rposition(|&c| c == child) {
                self.arena[p as usize].children.remove(pos);
                self.textarea_children_changed(p);
            }
            self.arena[child as usize].parent = None;
            if !self.connected_navigable_containers.is_empty() {
                let mut containers = std::mem::take(&mut self.connected_navigable_containers);
                containers.retain(|&node| self.is_connected(node));
                self.connected_navigable_containers = containers;
            }
            self.refresh_frozen_base(None);
            if let Some(previous) = previous_prolog {
                self.update_stylesheet_prolog(&previous);
            }
            self.finish_slot_tree_change(slots, [p]);
        }
        self.prune_past_form_names();
        if let Some(select) = select {
            self.normalize_select(select);
            self.queue_selectedcontent_update(select);
        }
        self.remove_detached_dialogs();
        self.remove_detached_popovers();
    }

    /// Remove every child as one operation, preserving each removed option's
    /// selectedness without selecting temporary fallbacks along the way.
    pub fn remove_children(&mut self, parent: NodeId) -> Vec<NodeId> {
        let parent = self.child_container(parent);
        let children = self.children(parent).to_vec();
        let radios = self.radio_groups_before_tree_change(parent);
        let select = children.iter().find_map(|&child| self.select_affected_by_option_subtree(child));
        for &child in &children {
            self.detach_node(child, false, true);
        }
        if !children.is_empty() {
            self.log_mutation(parent, |_| crate::MutationKind::ChildrenRemoved { children: children.clone() });
        }
        self.reconcile_radio_groups(radios);
        if let Some(select) = select {
            self.normalize_select(select);
            self.queue_selectedcontent_update(select);
        }
        children
    }

    /// Grow or truncate the option list without adding or removing groups.
    pub fn resize_select_options(&mut self, select: NodeId, length: usize) {
        self.touch_tree();
        const MAX_AUTOMATIC_OPTIONS: usize = 100_000;
        let options = self.select_option_nodes(select);
        match length.cmp(&options.len()) {
            std::cmp::Ordering::Greater if length <= MAX_AUTOMATIC_OPTIONS => {
                for _ in options.len()..length {
                    let option = self.create_element("option", Namespace::Html);
                    self.arena[option as usize].parent = Some(select);
                    self.arena[select as usize].children.push(option);
                    self.log_child(select, option, true);
                }
            }
            std::cmp::Ordering::Less => {
                for &option in options[length..].iter().rev() {
                    self.detach_node(option, false, false);
                }
            }
            _ => return,
        }
        self.normalize_select(select);
        if length < options.len() {
            self.queue_selectedcontent_update(select);
        } else {
            self.selectedcontent_options_inserted(select);
        }
    }

    /// Replace an option in its own parent, which can be an option group.
    pub fn replace_select_option(&mut self, select: NodeId, old: NodeId, option: NodeId) {
        if old == option {
            return;
        }
        let parent = self.parent(old).expect("a select option has a parent");
        let next = match self.next_sibling(old) {
            Some(node) if node == option => self.next_sibling(node),
            next => next,
        };
        self.detach_node(old, false, false);
        self.insert_before(parent, option, next);
        self.normalize_select(select);
        self.selectedcontent_options_inserted(select);
    }

    /// Append `child` to `parent`. Returns `child`.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> NodeId {
        assert!(self.is_live_node(parent) && self.is_live_node(child), "cannot insert an invalid or transferred node");
        let parent = self.child_container(parent);
        if self.is_document_fragment(child) {
            self.insert_fragment_children(parent, child, None);
            return child;
        }
        // The HTML and XML parsers populate new attributes directly.
        if self.is_input_type(child, "radio") {
            self.radio_inputs.insert(child);
        }
        let radios = self.radio_groups_before_tree_change(child);
        let old_select = self.select_affected_by_option_subtree(child);
        self.detach_node(child, false, false);
        self.insert_child_with_slots(parent, child, None);
        self.prune_past_form_names();
        self.textarea_children_changed(parent);
        self.inserted_subtree_steps(child);
        self.reconcile_radio_groups(radios);
        let new_select = self.select_affected_by_option_subtree(child);
        if let Some(select) = old_select.filter(|select| Some(*select) != new_select) {
            self.normalize_select(select);
            self.queue_selectedcontent_update(select);
        }
        if let Some(select) = new_select.filter(|select| Some(*select) != old_select) {
            // Appending an unselected option does not affect a first option
            // whose selectedness is already set.
            let first_stays_selected = select == parent && self.is_html_element(child, "option")
                && !self.selectedness(child) && !self.empty_selects.contains(&select)
                && self.children(select).iter().copied().find(|&node| self.is_element(node)).is_some_and(|first| first != child
                    && self.is_html_element(first, "option") && self.selectedness(first));
            if !first_stays_selected {
                self.normalize_select(select);
            }
        }
        self.selectedcontent_subtrees_inserted(&[child], new_select);
        child
    }

    /// Insert `child` into `parent` before `ref_node` (or append if `ref_node`
    /// is None or not a child of `parent`).
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, ref_node: Option<NodeId>) {
        self.insert_before_with_form(parent, child, ref_node, None);
    }

    /// Insert a node with its parser form owner already established when
    /// insertion steps run. Foster-parented controls can live outside it.
    pub fn insert_before_with_form(
        &mut self,
        parent: NodeId,
        child: NodeId,
        ref_node: Option<NodeId>,
        parser_form: Option<NodeId>,
    ) {
        assert!(self.is_live_node(parent) && self.is_live_node(child) && ref_node.is_none_or(|id| self.is_live_node(id)),
            "cannot insert using an invalid or transferred node");
        let parent = self.child_container(parent);
        if self.is_document_fragment(child) {
            self.insert_fragment_children(parent, child, ref_node);
            return;
        }
        if ref_node == Some(child) && self.parent(child) == Some(parent) {
            return;
        }
        // The HTML and XML parsers populate new attributes directly.
        if self.is_input_type(child, "radio") {
            self.radio_inputs.insert(child);
        }
        let radios = self.radio_groups_before_tree_change(child);
        let old_select = self.select_affected_by_option_subtree(child);
        self.detach_node(child, false, false);
        self.insert_child_with_slots(parent, child, ref_node);
        if let Some(form) = parser_form {
            self.associate_parser_form(child, form);
        }
        self.prune_past_form_names();
        self.textarea_children_changed(parent);
        self.inserted_subtree_steps(child);
        self.reconcile_radio_groups(radios);
        let new_select = self.select_affected_by_option_subtree(child);
        if let Some(select) = old_select.filter(|select| Some(*select) != new_select) {
            self.normalize_select(select);
            self.queue_selectedcontent_update(select);
        }
        if let Some(select) = new_select.filter(|select| Some(*select) != old_select) {
            self.normalize_select(select);
        }
        self.selectedcontent_subtrees_inserted(&[child], new_select);
    }

    fn insert_child_with_slots(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) {
        let slots = self.snapshot_slot_tree_change(child, [parent]);
        self.link_child_before(parent, child, reference);
        self.stylesheet_text_changed(parent, child);
        self.record_text_track_change(parent, child, true);
        self.finish_slot_tree_change(slots, [parent]);
    }

    fn link_child_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) {
        self.touch_tree();
        let previous_prolog = (parent == DOCUMENT_NODE && self.is_element(child))
            .then(|| self.stylesheet_prolog_nodes());
        self.arena[child as usize].parent = Some(parent);
        let children = &mut self.arena[parent as usize].children;
        if let Some(index) = reference.and_then(|node| children.iter().position(|&child| child == node)) {
            children.insert(index, child);
        } else {
            children.push(child);
        }
        self.log_child(parent, child, true);
        self.refresh_frozen_base(None);
        if let Some(previous) = previous_prolog {
            self.update_stylesheet_prolog(&previous);
        }
    }

    /// Reparent an existing node within one tree without running removal or insertion steps.
    pub fn move_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) -> Result<(), MoveError> {
        self.touch_tree();
        if !self.is_live_node(parent) || !self.is_live_node(child)
            || !(self.is_document_node(parent) || self.is_element(parent) || self.is_document_fragment(parent))
            || self.shadow_including_root(parent) != self.shadow_including_root(child)
            || self.is_shadow_including_descendant(parent, child)
        {
            return Err(MoveError::HierarchyRequest);
        }
        let reference = if reference == Some(child) { self.next_sibling(child) } else { reference };
        if reference.is_some_and(|node| !self.is_live_node(node) || self.parent(node) != Some(parent)) {
            return Err(MoveError::NotFound);
        }
        match self.kind(child) {
            NodeKind::Element { .. } if !self.is_document_fragment(child) => {
                if self.is_document_node(parent) && (self.document_element_in(parent).is_some()
                    || reference.is_some_and(|node| self.children(parent).iter().copied()
                        .skip_while(|&sibling| sibling != node)
                        .any(|sibling| matches!(self.kind(sibling), NodeKind::Doctype { .. }))))
                {
                    return Err(MoveError::HierarchyRequest);
                }
            }
            NodeKind::Text { .. } | NodeKind::Cdata { .. } if !self.is_document_node(parent) => {}
            NodeKind::Comment { .. } | NodeKind::ProcessingInstruction { .. } => {}
            _ => return Err(MoveError::HierarchyRequest),
        }
        let old_parent = self.parent(child).expect("a valid move has an old parent");
        let radios = self.radio_groups_before_tree_change(child);
        if old_parent == parent && reference == self.next_sibling(child) {
            self.reset_split_parser_form_owners(child);
            self.reconcile_radio_groups(radios);
            self.prune_past_form_names();
            return Ok(());
        }

        let previous_prolog = self.stylesheet_processing_instruction_data(child).is_some()
            && self.prolog().any(|node| node == child);
        let old_select = self.select_affected_by_option_subtree(child);
        let selectedcontent = self.selectedcontent_move_owners(child);
        let slots = self.snapshot_slot_tree_change(child, [old_parent, parent]);
        self.reset_split_parser_form_owners(child);
        self.log_child(old_parent, child, false);
        let siblings = &mut self.arena[old_parent as usize].children;
        let index = siblings.iter().position(|&node| node == child).expect("the old parent owns the node");
        siblings.remove(index);
        self.link_child_before(parent, child, reference);
        if (old_parent == DOCUMENT_NODE || parent == DOCUMENT_NODE)
            && self.stylesheet_processing_instruction_data(child).is_some()
            && previous_prolog != self.prolog().any(|node| node == child)
        {
            self.bump_stylesheet_revision(child);
        }
        self.reconcile_radio_groups(radios);
        if old_parent != parent {
            self.record_text_track_change(old_parent, child, false);
            self.record_text_track_change(parent, child, true);
        }
        self.finish_slot_tree_change(slots, [old_parent, parent]);
        self.prune_past_form_names();
        self.textarea_children_changed(old_parent);
        if parent != old_parent {
            self.textarea_children_changed(parent);
        }
        let new_select = self.select_affected_by_option_subtree(child);
        if old_select != new_select {
            for select in [old_select, new_select].into_iter().flatten() {
                self.normalize_select(select);
                self.queue_selectedcontent_update(select);
            }
        } else if let Some(select) = new_select.filter(|&select| self.has_attribute(select, "multiple")) {
            self.queue_selectedcontent_update(select);
        }
        self.selectedcontent_subtree_moved(selectedcontent);
        Ok(())
    }

    fn insert_fragment_children(&mut self, parent: NodeId, fragment: NodeId, reference: Option<NodeId>) {
        let children = self.children(fragment).to_vec();
        let was_parsing = self.begin_selectedcontent_parsing();
        for &child in &children {
            if reference.is_some() {
                self.insert_before(parent, child, reference);
            } else {
                self.append_child(parent, child);
            }
        }
        self.parsing_selectedcontent = was_parsing;
        if !was_parsing && !self.selectedcontent_nodes.is_empty() {
            let owner = children.iter().find_map(|&child| self.select_affected_by_option_subtree(child));
            self.selectedcontent_subtrees_inserted(&children, owner);
        }
    }

    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> Option<NodeId> {
        assert!(self.is_live_node(parent) && self.is_live_node(child), "cannot remove an invalid or transferred node");
        let parent = self.child_container(parent);
        if self.parent(child) != Some(parent) {
            return None;
        }
        self.detach(child);
        Some(child)
    }

    /// Deep-clone `id` (detached). With `deep`, recursively clones children.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        self.clone_node_filtering(id, deep, |_, _| true)
    }

    pub(crate) fn clone_node_filtering(&mut self, id: NodeId, deep: bool, include: fn(&Self, NodeId) -> bool) -> NodeId {
        assert!(self.is_live_node(id), "cannot clone an invalid or transferred node");
        let kind = self.arena[id as usize].kind.clone();
        let nid = self.alloc(kind.clone());
        if matches!(kind, NodeKind::Element { name, namespace: Namespace::Html, .. } if name.eq_ignore_ascii_case("template")) {
            let content = self.create_document_fragment();
            self.template_contents.insert(nid, content);
        }
        if deep {
            let kids = self.arena[id as usize].children.clone();
            for c in kids {
                if include(self, c) {
                    let cc = self.clone_node_filtering(c, true, include);
                    self.append_child(nid, cc);
                }
            }
            if let Some(source_content) = self.template_content(id) {
                if let Some(clone_content) = self.template_content(nid) {
                    let content_children = self.children(source_content).to_vec();
                    for c in content_children {
                        if include(self, c) {
                            let cc = self.clone_node_filtering(c, true, include);
                            self.append_child(clone_content, cc);
                        }
                    }
                }
            }
        }
        if let Some(shadow) = self.shadow_root(id).filter(|shadow| shadow.options.clonable) {
            let root = self.attach_shadow(nid, shadow.options, shadow.declarative).expect("cloned shadow host");
            for child in self.children(shadow.node).to_vec() {
                if include(self, child) {
                    let copied = self.clone_node_filtering(child, true, include);
                    self.append_child(root, copied);
                }
            }
        }
        if let Some(nonce) = self.nonce_overrides.get(&id).cloned() {
            self.set_nonce(nid, nonce);
        }
        if self.script_already_started(id) {
            self.mark_script_started(nid);
        }
        if let Some(value) = self.clone_textarea_value(id, deep) {
            self.textarea_values.insert(nid, value);
        }
        if let Some(state) = self.input_check_states.get(&id).copied() {
            self.input_check_states.insert(nid, state);
        }
        if let Some(value) = self.live_input_values.get(&id).cloned() {
            self.live_input_values.insert(nid, value);
        }
        if self.user_edited_text_controls.contains(&id) { self.user_edited_text_controls.insert(nid); }
        if let Some(state) = self.option_states.get(&id).copied() {
            self.option_states.insert(nid, state);
        }
        if self.empty_selects.contains(&id) {
            self.set_select_index(nid, -1);
        }
        nid
    }

    /// Copy a node from another document into this document's arena.
    /// The returned node is detached and all copied descendants belong here.
    pub fn import_node(&mut self, source: &Document, id: NodeId, deep: bool) -> NodeId {
        assert!(source.is_live_node(id), "cannot import an invalid or transferred node");
        let copy = self.alloc(source.kind(id).clone());
        if source.template_content(id).is_some() {
            let content = self.create_document_fragment();
            self.template_contents.insert(copy, content);
        }
        if deep {
            for &child in source.children(id) {
                let imported = self.import_node(source, child, true);
                self.append_child(copy, imported);
            }
            if let Some(source_content) = source.template_content(id) {
                let content = self.template_content(copy).expect("imported template content");
                for &child in source.children(source_content) {
                    let imported = self.import_node(source, child, true);
                    self.append_child(content, imported);
                }
            }
        }
        if let Some(shadow) = source.shadow_root(id).filter(|shadow| shadow.options.clonable) {
            let root = self.attach_shadow(copy, shadow.options, shadow.declarative).expect("imported shadow host");
            for &child in source.children(shadow.node) {
                let imported = self.import_node(source, child, true);
                self.append_child(root, imported);
            }
        }
        if let Some(nonce) = source.nonce_overrides.get(&id) {
            self.set_nonce(copy, nonce.clone());
        }
        if source.script_already_started(id) {
            self.mark_script_started(copy);
        }
        if let Some(value) = source.clone_textarea_value(id, deep) {
            self.textarea_values.insert(copy, value);
        }
        if let Some(state) = source.input_check_states.get(&id).copied() {
            self.input_check_states.insert(copy, state);
        }
        if let Some(value) = source.live_input_values.get(&id).cloned() {
            self.live_input_values.insert(copy, value);
        }
        if source.user_edited_text_controls.contains(&id) { self.user_edited_text_controls.insert(copy); }
        if let Some(state) = source.option_states.get(&id).copied() {
            self.option_states.insert(copy, state);
        }
        if source.empty_selects.contains(&id) {
            self.set_select_index(copy, -1);
        }
        copy
    }

    /// Move a source subtree into this arena as a detached destination subtree.
    ///
    /// All validation and fallible vector reservations precede mutation. The
    /// returned mapping includes every ordinary descendant and each owned
    /// template content fragment and shadow root. Old slots become non-reusable tombstones;
    /// IDs of all unaffected source and destination nodes stay unchanged.
    /// JavaScript wrappers and host-owned state must be migrated separately.
    pub fn transfer_subtree_from(
        &mut self,
        source: &mut Document,
        root: NodeId,
    ) -> Result<SubtreeTransfer, TransferError> {
        self.transfer_from(source, root, false)
    }

    /// Move all children of a foreign fragment as one batch, leaving the
    /// original fragment in its source document.
    pub fn transfer_fragment_children_from(
        &mut self, source: &mut Document, fragment: NodeId,
    ) -> Result<SubtreeTransfer, TransferError> {
        self.transfer_from(source, fragment, true)
    }

    fn transfer_from(
        &mut self, source: &mut Document, root: NodeId, children_only: bool,
    ) -> Result<SubtreeTransfer, TransferError> {
        source.touch_tree();
        let Some(root_node) = source.arena.get(root as usize) else { return Err(TransferError::InvalidRoot) };
        match root_node.kind {
            NodeKind::Transferred => return Err(TransferError::InvalidRoot),
            NodeKind::Document => return Err(TransferError::DocumentNode),
            _ => {}
        }
        if children_only {
            if !source.is_document_fragment(root) { return Err(TransferError::InvalidRoot); }
        } else {
            if source.template_contents.values().any(|&id| id == root) {
                return Err(TransferError::OwnedTemplateContent);
            }
            if source.shadow_host(root).is_some() {
                return Err(TransferError::OwnedShadowRoot);
            }
        }
        if let Some(parent) = root_node.parent {
            let parent = source.arena.get(parent as usize).ok_or(TransferError::InvalidTopology)?;
            if matches!(parent.kind, NodeKind::Transferred) || parent.children.iter().filter(|&&id| id == root).count() != 1 {
                return Err(TransferError::InvalidTopology);
            }
        }
        let mut ids = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = if children_only {
            root_node.children.iter().rev().copied().collect()
        } else {
            vec![root]
        };
        let roots = pending.clone();
        while let Some(id) = pending.pop() {
            if (children_only && id == root) || !seen.insert(id) { return Err(TransferError::InvalidTopology); }
            let node = source.arena.get(id as usize).ok_or(TransferError::InvalidTopology)?;
            if matches!(node.kind, NodeKind::Transferred | NodeKind::Document) {
                return Err(TransferError::InvalidTopology);
            }
            ids.push(id);
            for &child in node.children.iter().rev() {
                let child_node = source.arena.get(child as usize).ok_or(TransferError::InvalidTopology)?;
                if child_node.parent != Some(id) { return Err(TransferError::InvalidTopology); }
                pending.push(child);
            }
            for content in [source.template_content(id), source.shadow_root(id).map(|shadow| shadow.node)]
                .into_iter().flatten()
            {
                let content_node = source.arena.get(content as usize).ok_or(TransferError::InvalidTopology)?;
                if content_node.parent.is_some() || !source.is_document_fragment(content) {
                    return Err(TransferError::InvalidTopology);
                }
                pending.push(content);
            }
        }
        if roots.iter().any(|&id| {
            if children_only { source.parent(id) != Some(root) }
            else { root_node.parent.is_some_and(|parent| seen.contains(&parent)) }
        }) {
            return Err(TransferError::InvalidTopology);
        }
        let total = ids.len() + usize::from(children_only);
        let last = self.arena.len().checked_add(total).and_then(|n| n.checked_sub(1)).ok_or(TransferError::Capacity)?;
        u32::try_from(last).map_err(|_| TransferError::Capacity)?;
        self.arena.try_reserve(total).map_err(|_| TransferError::Capacity)?;
        let pending_count = source.pending_toggle_tasks.iter().filter(|(node, _, _)| seen.contains(node)).count();
        self.pending_toggle_tasks.try_reserve(pending_count).map_err(|_| TransferError::Capacity)?;
        let start = self.arena.len() + usize::from(children_only);
        let nodes: BTreeMap<NodeId, NodeId> = ids.iter().enumerate()
            .map(|(index, &id)| (id, (start + index) as NodeId)).collect();
        let new_root = if children_only { self.create_document_fragment() } else { nodes[&root] };

        for &id in roots.iter().rev() {
            source.detach(id);
        }
        for &id in &ids {
            let mut node = std::mem::replace(&mut source.arena[id as usize], Node {
                kind: NodeKind::Transferred, parent: None, children: Vec::new(),
            });
            node.parent = if id == root { None } else { node.parent.map(|parent| nodes[&parent]) };
            for child in &mut node.children { *child = nodes[child]; }
            self.arena.push(node);
        }
        if children_only {
            for &id in roots.iter().rev() {
                self.link_child_before(new_root, nodes[&id], None);
            }
        }
        for &id in &ids {
            let mapped = nodes[&id];
            if let Some(names) = source.past_form_names.remove(&id) {
                self.past_form_names.insert(mapped, names.into_iter().filter_map(|(name, control)| {
                    nodes.get(&control).map(|&control| (name, control))
                }).collect());
            }
            if source.selectedcontent_nodes.remove(&id) {
                self.selectedcontent_nodes.insert(mapped);
                source.selectedcontent_snapshots.remove(&id);
            }
            if let Some(origin) = source.selectedcontent_clone_sources.remove(&id).and_then(|origin| nodes.get(&origin)) {
                self.selectedcontent_clone_sources.insert(mapped, *origin);
            }
            source.selectedcontent_updates.remove(&id);
            if let Some(content) = source.template_contents.remove(&id) {
                self.template_contents.insert(mapped, nodes[&content]);
            }
            if let Some(mut shadow) = source.shadow_roots.remove(&id) {
                source.shadow_hosts.remove(&shadow.node);
                shadow.node = nodes[&shadow.node];
                self.shadow_hosts.insert(shadow.node, mapped);
                self.shadow_roots.insert(mapped, shadow);
            }
            if let Some(assigned) = source.manual_slot_nodes.remove(&id) {
                self.manual_slot_nodes.insert(mapped, assigned.into_iter().filter_map(|node| nodes.get(&node).copied()).collect());
            }
            if let Some(nonce) = source.nonce_overrides.remove(&id) {
                self.set_nonce(mapped, nonce);
            }
            if source.started_scripts.remove(&id) {
                self.mark_script_started(mapped);
            }
            if source.non_forced_async_scripts.remove(&id) {
                self.clear_script_force_async(mapped);
            }
            if source.legacy_isindex_inputs.remove(&id) { self.legacy_isindex_inputs.insert(mapped); }
            if source.explicitly_enabled_stylesheet_links.remove(&id) {
                self.explicitly_enabled_stylesheet_links.insert(mapped);
            }
            // Activation belongs to the document that processed the reference.
            source.activated_object_declarations.remove(&id);
            if let Some(revision) = source.embedded_resource_revisions.remove(&id) {
                self.embedded_resource_revisions.insert(mapped, revision);
            }
            source.stylesheet_rule_overrides.remove(&id);
            source.stylesheet_media_overrides.remove(&id);
            if let Some(revision) = source.stylesheet_revisions.remove(&id) {
                self.stylesheet_revisions.insert(mapped, revision);
            }
            if source.frame_connections.remove(&id).is_some() {
                self.frame_connections.insert(mapped, FrameConnection::default());
            }
            if let Some(revision) = source.commandfor_revisions.remove(&id) {
                self.commandfor_revisions.insert(mapped, revision);
            }
            if let Some(revision) = source.popover_target_revisions.remove(&id) {
                self.popover_target_revisions.insert(mapped, revision);
            }
            if source.stopped_marquees.remove(&id) {
                self.stopped_marquees.insert(mapped);
            }
            if source.text_track_nodes.remove(&id) {
                self.text_track_nodes.insert(mapped);
            }
            if let Some(mode) = source.text_track_modes.remove(&id) {
                self.text_track_modes.insert(mapped, mode);
            }
            if let Some(value) = source.textarea_values.remove(&id) { self.textarea_values.insert(mapped, value); }
            if let Some(selection) = source.text_selections.remove(&id) { self.text_selections.insert(mapped, selection); }
            if source.radio_inputs.remove(&id) { self.radio_inputs.insert(mapped); }
            if let Some(state) = source.input_check_states.remove(&id) { self.input_check_states.insert(mapped, state); }
            if let Some(value) = source.live_input_values.remove(&id) { self.live_input_values.insert(mapped, value); }
            if let Some(point) = source.image_submit_points.remove(&id) { self.image_submit_points.insert(mapped, point); }
            if source.user_edited_text_controls.remove(&id) { self.user_edited_text_controls.insert(mapped); }
            if let Some(state) = source.option_states.remove(&id) { self.option_states.insert(mapped, state); }
            if source.empty_selects.remove(&id) { self.empty_selects.insert(mapped); }
            if let Some(state) = source.output_states.remove(&id) { self.output_states.insert(mapped, state); }
            if let Some(message) = source.custom_form_errors.remove(&id) { self.custom_form_errors.insert(mapped, message); }
            if let Some(owner) = source.parser_form_owners.remove(&id).and_then(|owner| nodes.get(&owner)) {
                self.parser_form_owners.insert(mapped, *owner);
            }
            if let Some(files) = source.selected_files.remove(&id) { self.selected_files.insert(mapped, files); }
            if let Some(value) = source.dialog_return_values.remove(&id) { self.dialog_return_values.insert(mapped, value); }
        }
        source.open_dialogs.retain(|id| !seen.contains(id));
        for assigned in source.manual_slot_nodes.values_mut() {
            assigned.retain(|node| !seen.contains(node));
        }
        source.modal_dialogs.retain(|id| !seen.contains(id));
        source.top_layer.retain(|id| !seen.contains(id));
        source.open_popovers.retain(|popover| !seen.contains(&popover.node));
        if source.fragment_target.is_some_and(|id| seen.contains(&id)) { source.fragment_target = None; }
        source.pending_slot_changes.retain(|id| {
            if let Some(&mapped) = nodes.get(id) {
                self.pending_slot_changes.push(mapped);
                false
            } else { true }
        });
        source.pending_toggle_tasks.retain(|&(id, old, new)| {
            if let Some(&mapped) = nodes.get(&id) {
                self.pending_toggle_tasks.push_back((mapped, old, new));
                false
            } else { true }
        });
        Ok(SubtreeTransfer { root: new_root, nodes })
    }

    /// Depth-first document order of all nodes reachable from the document
    /// node, as (node, index) pairs. Used for `compareDocumentPosition`.
    pub fn document_order(&self) -> Vec<NodeId> {
        let mut out = Vec::with_capacity(self.arena.len());
        let mut stack = vec![DOCUMENT_NODE];
        while let Some(n) = stack.pop() {
            out.push(n);
            let kids = &self.arena[n as usize].children;
            for &c in kids.iter().rev() {
                stack.push(c);
            }
        }
        out
    }

    // ---- tree navigation ------------------------------------------------------

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.arena[id as usize].parent
    }

    /// Root of the node's current tree, including detached element trees.
    pub fn tree_root(&self, node: NodeId) -> NodeId {
        std::iter::successors(Some(node), |&current| self.parent(current))
            .last()
            .unwrap_or(node)
    }

    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.arena[id as usize].children
    }

    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.arena[id as usize].children.first().copied()
    }

    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.arena[id as usize].children.last().copied()
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        let p = self.arena[id as usize].parent?;
        let sibs = &self.arena[p as usize].children;
        let pos = sibs.iter().position(|&c| c == id)?;
        sibs.get(pos + 1).copied()
    }

    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        let p = self.arena[id as usize].parent?;
        let sibs = &self.arena[p as usize].children;
        let pos = sibs.iter().position(|&c| c == id)?;
        pos.checked_sub(1).map(|i| sibs[i])
    }

    // ---- element helpers ------------------------------------------------------

    /// Update the element engaged by the primary pointer in this document.
    /// A painted text run engages its containing element.
    pub fn set_pointer_active(&mut self, hit: Option<NodeId>) -> bool {
        let node = hit
            .filter(|&id| self.is_live_node(id) && self.is_connected(id))
            .and_then(|id| {
                std::iter::successors(Some(id), |&id| self.flat_parent(id))
                    .find(|&id| self.is_element(id))
            });
        std::mem::replace(&mut self.pointer_active, node) != node
    }

    /// Match the pressed element, its flat-tree ancestors and controls of any
    /// labels on that path. A control matched through a label adds no ancestors.
    pub fn is_pointer_active(&self, node: NodeId) -> bool {
        let Some(target) = self.pointer_active.filter(|&target| self.is_connected(target)) else {
            return false;
        };
        let labelable = self.is_labelable(node);
        let id = labelable.then(|| self.get_attribute(node, "id")).flatten();
        std::iter::successors(Some(target), |&node| self.flat_parent(node)).any(|ancestor| {
            ancestor == node || (labelable && self.is_html_element(ancestor, "label")
                && self.get_attribute(ancestor, "for").is_none_or(|target| id == Some(target))
                && self.labeled_control(ancestor) == Some(node))
        })
    }

    /// Update the indicated box and any image-map area associated with it.
    pub fn set_pointer_hover(&mut self, hit: Option<NodeId>, area: Option<NodeId>) -> bool {
        let targets = [hit, area].map(|node| node.filter(|&node| self.is_connected(node)));
        std::mem::replace(&mut self.pointer_hover, targets) != targets
    }

    /// Match the designated elements, their flat-tree ancestors, and labels' controls.
    pub fn is_pointer_hovered(&self, node: NodeId) -> bool {
        let labelable = self.is_labelable(node);
        self.pointer_hover.into_iter().flatten().filter(|&target| self.is_connected(target))
            .any(|target| {
                std::iter::successors(Some(target), |&current| {
                    if self.top_layer().contains(&current) {
                        return None;
                    }
                    self.flat_parent(current)
                }).any(|ancestor| {
                    ancestor == node || (labelable && self.is_html_element(ancestor, "label")
                        && self.labeled_control(ancestor) == Some(node))
                })
            })
    }

    pub fn is_element(&self, id: NodeId) -> bool {
        self.kind(id).is_element()
    }

    /// Tag name of an element node, or None for other kinds.
    pub fn element_name(&self, id: NodeId) -> Option<&str> {
        match self.kind(id) {
            NodeKind::Element { name, .. } => Some(name),
            _ => None,
        }
    }

    pub fn element_namespace(&self, id: NodeId) -> Option<&Namespace> {
        match self.kind(id) {
            NodeKind::Element { namespace, .. } => Some(namespace),
            _ => None,
        }
    }

    pub fn attributes(&self, id: NodeId) -> Option<&[Attribute]> {
        match self.kind(id) {
            NodeKind::Element { attributes, .. } => Some(attributes),
            _ => None,
        }
    }

    /// Get an attribute value by local name (HTML: case-insensitive name).
    pub fn get_attribute(&self, id: NodeId, name: &str) -> Option<&str> {
        let attrs = self.attributes(id)?;
        // Selector matching calls this constantly, nearly always with a
        // lowercase name: only allocate for the rest.
        if !name.bytes().any(|b| b.is_ascii_uppercase()) {
            return attrs.iter().find(|a| a.name == name).map(|a| a.value.as_str());
        }
        let name_lc = name.to_ascii_lowercase();
        attrs
            .iter()
            .find(|a| a.name == name_lc || a.name == name)
            .map(|a| a.value.as_str())
    }

    /// The first connected HTML base element with an href, in tree order.
    pub fn first_base_href(&self) -> Option<(NodeId, &str)> {
        self.first_base_href_before(None)
    }

    /// Ignore base elements created at or after the given parser node.
    pub fn first_base_href_before(&self, before: Option<NodeId>) -> Option<(NodeId, &str)> {
        let mut pending = vec![DOCUMENT_NODE];
        while let Some(node) = pending.pop() {
            if before.is_none_or(|limit| node < limit) && self.is_html_element(node, "base") {
                if let Some(href) = self.content_attribute(node, "href") {
                    return Some((node, href));
                }
            }
            pending.extend(self.children(node).iter().rev().copied());
        }
        None
    }

    /// The address against which the active base href was frozen, if it
    /// differs from the document's current fallback context.
    pub fn frozen_base_fallback(&self) -> Option<&str> {
        self.frozen_base.as_ref().map(|(_, fallback)| fallback.as_str())
    }

    /// A history state edit changes the address without changing :target.
    pub fn set_url_without_fragment_target(&mut self, url: Option<String>) {
        if self.url != url && self.frozen_base.is_none() {
            self.frozen_base = self.inherited_base_url.as_ref().or(self.url.as_ref())
                .and_then(|fallback| self.first_base_href().map(|(owner, _)| (owner, fallback.clone())));
        }
        self.url = url;
    }

    fn refresh_frozen_base(&mut self, changed_href: Option<NodeId>) {
        if let Some((owner, _)) = &self.frozen_base {
            if changed_href == Some(*owner) || self.first_base_href().map(|(node, _)| node) != Some(*owner) {
                self.frozen_base = None;
            }
        }
    }

    /// Read an unnamespaced content attribute by its local name.
    pub fn content_attribute(&self, id: NodeId, name: &str) -> Option<&str> {
        self.attributes(id)?.iter()
            .find(|attribute| attribute.namespace.is_none() && attribute.name == name)
            .map(|attribute| attribute.value.as_str())
    }

    pub fn has_attribute(&self, id: NodeId, name: &str) -> bool {
        self.get_attribute(id, name).is_some()
    }

    /// Set (or add) an attribute on an element. Returns true if replaced.
    pub fn set_attribute(&mut self, id: NodeId, name: &str, value: &str) -> bool {
        self.touch_tree();
        let name_lc = name.to_ascii_lowercase();
        let radios = self.radio_groups_before_id_change(id, &name_lc, Some(value));
        let slots = self.snapshot_slot_attribute_change(id, &name_lc);
        let was_email = name_lc == "type" && self.is_input_type(id, "email");
        if self.is_element(id) {
            self.log_attribute(id, &name_lc, None);
        }
        let NodeKind::Element { attributes, .. } = &mut self.arena[id as usize].kind else {
            return false;
        };
        let (replaced, null_namespace) = if let Some(attribute) = attributes.iter_mut().find(|a| attribute_matches_qualified_name(a, name, &name_lc)) {
            attribute.value = value.to_owned();
            (true, attribute.namespace.is_none())
        } else {
            attributes.push(Attribute {
                name: name_lc.clone(),
                prefix: None,
                namespace: None,
                value: value.to_owned(),
            });
            (false, true)
        };
        if null_namespace {
            self.reflected_target_changed(id, &name_lc);
            self.embedded_resource_attribute_changed(id, &name_lc);
            self.reconcile_radio_groups(radios);
        }
        self.update_null_namespace_attribute(id, &name_lc, replaced, null_namespace);
        if was_email { self.left_email_state(id); }
        self.finish_slot_assignment_change(slots);
        replaced
    }

    /// Set an attribute by expanded name. Replacing one retains its original prefix.
    pub fn set_attribute_ns(&mut self, id: NodeId, attribute: Attribute) {
        self.touch_tree();
        let name = attribute.name.clone();
        let radios = if attribute.namespace.is_none() {
            self.radio_groups_before_id_change(id, &name, Some(&attribute.value))
        } else {
            Vec::new()
        };
        let slots = attribute.namespace.is_none().then(|| self.snapshot_slot_attribute_change(id, &name));
        if self.is_element(id) {
            self.log_attribute(id, &name, attribute.namespace.clone());
        }
        let NodeKind::Element { attributes, .. } = &mut self.arena[id as usize].kind else {
            return;
        };
        let replaced = if let Some(prior) = attributes.iter_mut().find(|prior| {
            prior.name == name && prior.namespace == attribute.namespace
        }) {
            prior.value = attribute.value;
            true
        } else {
            attributes.push(attribute);
            false
        };
        if let Some(slots) = slots {
            self.reflected_target_changed(id, &name);
            self.embedded_resource_attribute_changed(id, &name);
            self.update_null_namespace_attribute(id, &name, replaced, true);
            self.reconcile_radio_groups(radios);
            self.finish_slot_assignment_change(slots);
        }
    }

    fn update_null_namespace_attribute(&mut self, id: NodeId, name_lc: &str, replaced: bool, null_namespace: bool) {
        if null_namespace {
            if name_lc == "nonce" {
                self.nonce_overrides.remove(&id);
            }
            self.frame_name_attribute_changed(id, name_lc);
        }
        if null_namespace && name_lc == "href" && self.is_html_element(id, "base") {
            self.refresh_frozen_base(Some(id));
        }
        if name_lc == "popover" { self.popover_attribute_changed(id); }
        if name_lc == "declare" && !replaced {
            self.activated_object_declarations.remove(&id);
        }
        if name_lc == "async" && self.is_html_element(id, "script") {
            self.clear_script_force_async(id);
        }
        if name_lc == "form" && self.is_listed_form_control(id) {
            self.parser_form_owners.remove(&id);
        }
        if matches!(name_lc, "form" | "id") {
            self.prune_past_form_names();
        }
        if name_lc == "open" && !replaced && self.is_html_element(id, "details") {
            self.queue_details_toggle(id, false, true);
        }
        if name_lc == "open" && !replaced {
            self.track_open_dialog(id);
            self.enforce_details_group(id, true);
        } else if name_lc == "name" {
            self.enforce_details_group(id, false);
        }
        if self.is_html_element(id, "input") {
            if null_namespace && (name_lc != "checked" || !replaced) {
                self.input_check_attribute_changed(id, name_lc);
            }
            match name_lc {
                "type" => self.input_type_selection_changed(id),
                "value" => self.clamp_text_selection(id),
                _ => {}
            }
        }
        if matches!(name_lc, "type" | "min" | "max" | "step" | "value")
            && self.live_input_values.contains_key(&id)
        {
            self.refresh_numeric_range_value(id);
        }
        if name_lc == "media" {
            self.stylesheet_media_overrides.remove(&id);
        }
        if matches!(name_lc, "type" | "href" | "rel" | "crossorigin" | "integrity") {
            self.bump_stylesheet_revision(id);
        }
        if name_lc == "type" {
            self.record_inline_stylesheet_association(id);
        }
        self.selection_attribute_changed(id, name_lc, !replaced, false);
    }

    pub fn accepts_css_type(&self, node: NodeId) -> bool {
        self.get_attribute(node, "type").is_none_or(|value| value.is_empty() || value.eq_ignore_ascii_case("text/css"))
    }

    fn is_style_element(&self, node: NodeId) -> bool {
        self.element_name(node) == Some("style")
            && matches!(self.element_namespace(node), Some(Namespace::Html | Namespace::Svg))
    }

    pub fn is_css_style_element(&self, node: NodeId) -> bool {
        self.is_style_element(node) && self.accepts_css_type(node)
    }

    pub fn style_element_disabled(&self, node: NodeId) -> bool {
        self.is_css_style_element(node)
            && self.stylesheet_disabled_for_set(node, self.active_stylesheet_set())
    }

    pub fn stylesheet_disabled_for_set(&self, node: NodeId, active: Option<&str>) -> bool {
        (self.is_html_element(node, "link") && self.content_attribute(node, "disabled").is_some())
            || self.stylesheet_disabled_override(node).unwrap_or_else(|| {
                self.tree_root(node) == DOCUMENT_NODE
                    && self.content_attribute(node, "title")
                        .is_some_and(|title| !title.is_empty() && Some(title) != active)
            })
    }

    pub fn stylesheet_disabled_override(&self, node: NodeId) -> Option<bool> {
        self.stylesheet_disabled_overrides.get(&node).copied()
    }

    /// Whether removal of the link's disabled attribute explicitly enabled it.
    pub fn link_stylesheet_explicitly_enabled(&self, node: NodeId) -> bool {
        self.explicitly_enabled_stylesheet_links.contains(&node)
    }

    pub fn set_style_element_disabled(&mut self, node: NodeId, disabled: bool) {
        if self.is_css_style_element(node) && self.is_connected(node) {
            self.stylesheet_disabled_overrides.insert(node, disabled);
        }
    }

    pub fn set_associated_sheet_disabled(&mut self, node: NodeId, disabled: bool) {
        if self.is_html_element(node, "link") || self.stylesheet_processing_instruction_data(node).is_some() {
            self.stylesheet_disabled_overrides.insert(node, disabled);
        } else {
            self.set_style_element_disabled(node, disabled);
        }
    }

    /// Remove the attribute with this namespace and local name.
    pub fn remove_attribute_ns(&mut self, id: NodeId, namespace: Option<&str>, local: &str) -> bool {
        if namespace.is_none() && self.content_attribute(id, local).is_some() {
            return self.remove_attribute(id, local);
        }
        self.touch_tree();
        let NodeKind::Element { attributes, .. } = &mut self.arena[id as usize].kind else {
            return false;
        };
        let found = attributes.iter().position(|attribute| {
            attribute.name == local && attribute.namespace.as_ref().map(Namespace::as_str) == namespace
        });
        match found {
            Some(at) => {
                let removed = attributes.remove(at);
                self.log_attribute(id, local, removed.namespace);
                true
            }
            None => false,
        }
    }

    pub fn remove_attribute(&mut self, id: NodeId, name: &str) -> bool {
        self.touch_tree();
        let name_lc = name.to_ascii_lowercase();
        let radios = self.radio_groups_before_id_change(id, &name_lc, None);
        let slots = self.snapshot_slot_attribute_change(id, &name_lc);
        let was_email = name_lc == "type" && self.is_input_type(id, "email");
        if self.has_attribute(id, name) {
            self.log_attribute(id, &name_lc, None);
        }
        if let NodeKind::Element { attributes, .. } = &mut self.arena[id as usize].kind {
            if let Some(pos) = attributes.iter().position(|a| attribute_matches_qualified_name(a, name, &name_lc)) {
                let removed = attributes.remove(pos);
                if removed.namespace.is_none() {
                    if removed.name == "nonce" {
                        self.nonce_overrides.remove(&id);
                    }
                    self.reconcile_radio_groups(radios);
                    self.reflected_target_changed(id, &removed.name);
                    if removed.name == "popover" { self.popover_attribute_changed(id); }
                    self.embedded_resource_attribute_changed(id, &removed.name);
                    self.frame_name_attribute_changed(id, &removed.name);
                    if removed.name == "href" && self.is_html_element(id, "base") {
                        self.refresh_frozen_base(Some(id));
                    }
                    if removed.name == "disabled" && self.is_html_element(id, "link") {
                        self.explicitly_enabled_stylesheet_links.insert(id);
                    }
                    if removed.name == "media" {
                        self.stylesheet_media_overrides.remove(&id);
                    }
                    if matches!(removed.name.as_str(), "type" | "href" | "rel" | "crossorigin" | "integrity") {
                        self.bump_stylesheet_revision(id);
                    }
                    if removed.name == "type" {
                        self.record_inline_stylesheet_association(id);
                    }
                }
                if removed.name == "declare" && removed.namespace.is_none() {
                    self.activated_object_declarations.remove(&id);
                }
                if matches!(name_lc.as_str(), "form" | "id") {
                    self.prune_past_form_names();
                }
                if self.is_html_element(id, "input") {
                    if removed.namespace.is_none() {
                        self.input_check_attribute_changed(id, &removed.name);
                    }
                    match name_lc.as_str() {
                        "type" => self.input_type_selection_changed(id),
                        "value" => self.clamp_text_selection(id),
                        _ => {}
                    }
                }
                if was_email { self.left_email_state(id); }
                if matches!(name_lc.as_str(), "min" | "max" | "step" | "value")
                    && self.live_input_values.contains_key(&id)
                {
                    self.refresh_numeric_range_value(id);
                }
                self.selection_attribute_changed(id, &name_lc, true, true);
                if name_lc == "open" && self.is_html_element(id, "details") {
                    self.queue_details_toggle(id, true, false);
                }
                if name_lc == "open" && self.is_html_element(id, "dialog") {
                    self.forget_open_dialog(id);
                }
                self.finish_slot_assignment_change(slots);
                return true;
            }
        }
        false
    }

    // ---- queries -----------------------------------------------------------

    /// Concatenated text of all descendant text nodes.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        if let NodeKind::Text { data } | NodeKind::Cdata { data } = self.kind(id) {
            out.push_str(data);
        }
        for &c in &self.arena[id as usize].children {
            self.collect_text(c, out);
        }
    }

    /// Concatenated data of the node's immediate text children.
    pub fn child_text_content(&self, id: NodeId) -> String {
        self.children(id).iter().filter_map(|&child| match self.kind(child) {
            NodeKind::Text { data } | NodeKind::Cdata { data } => Some(data.as_str()),
            _ => None,
        }).collect()
    }

    pub fn character_data(&self, id: NodeId) -> Option<&str> {
        match self.kind(id) {
            NodeKind::Text { data } | NodeKind::Cdata { data } | NodeKind::Comment { data } | NodeKind::ProcessingInstruction { data, .. } => Some(data),
            _ => None,
        }
    }

    /// First element with the given `id` attribute (depth-first).
    pub fn get_element_by_id(&self, id: &str) -> Option<NodeId> {
        self.get_element_by_id_in_tree(DOCUMENT_NODE, id)
    }

    /// First element with the given `id` in the root's tree, including the
    /// root when it is itself an element. This also works for detached trees.
    pub fn get_element_by_id_in_tree(&self, root: NodeId, id: &str) -> Option<NodeId> {
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if self.is_element(node) && self.get_attribute(node, "id") == Some(id) {
                return Some(node);
            }
            pending.extend(self.children(node).iter().rev().copied());
        }
        None
    }

    /// All descendant elements with the given tag name (`*` matches all).
    /// HTML tag names are compared case-insensitively.
    pub fn get_elements_by_tag_name(&self, name: &str) -> Vec<NodeId> {
        self.get_elements_by_tag_name_in_tree(DOCUMENT_NODE, name)
    }

    /// All descendant elements under a particular root with the given tag name.
    pub fn get_elements_by_tag_name_in_tree(&self, root: NodeId, name: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        let name_lc = name.to_ascii_lowercase();
        self.collect_elements(root, &name_lc, &mut out);
        out
    }

    fn collect_elements(&self, id: NodeId, name_lc: &str, out: &mut Vec<NodeId>) {
        if let NodeKind::Element { name, .. } = self.kind(id) {
            if name_lc == "*" || name.eq_ignore_ascii_case(name_lc) {
                out.push(id);
            }
        }
        for &c in &self.arena[id as usize].children {
            self.collect_elements(c, name_lc, out);
        }
    }

    /// All descendant elements whose `class` attribute contains `class`.
    pub fn get_elements_by_class_name(&self, class: &str) -> Vec<NodeId> {
        self.get_elements_by_tag_name("*")
            .into_iter()
            .filter(|&n| {
                self.get_attribute(n, "class")
                    .map(|c| c.split_whitespace().any(|c| c == class))
                    .unwrap_or(false)
            })
            .collect()
    }

    /// Replace character data or replace an element's children with one text node.
    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        self.touch_tree();
        match &mut self.arena[id as usize].kind {
            NodeKind::Text { data } | NodeKind::Cdata { data } | NodeKind::Comment { data } | NodeKind::ProcessingInstruction { data, .. } => {
                let old = std::mem::replace(data, text.to_owned());
                self.log_mutation(id, |_| crate::MutationKind::CharacterData { old });
                if self.stylesheet_processing_instruction_data(id).is_some() {
                    self.bump_stylesheet_revision(id);
                }
                if let Some(parent) = self.parent(id) {
                    self.stylesheet_text_changed(parent, id);
                }
                return;
            }
            NodeKind::Element { .. } => {}
            _ => return,
        }
        let target = self.child_container(id);
        let children = self.children(target).to_vec();
        for c in children {
            self.remove_child(target, c);
        }
        if !text.is_empty() {
            let t = self.create_text(text);
            self.append_child(id, t);
        }
    }

    /// The root element (`<html>`), i.e. first element child of the document.
    pub fn document_element(&self) -> Option<NodeId> {
        self.document_element_in(DOCUMENT_NODE)
    }

    /// First element child of a particular Document node.
    pub fn document_element_in(&self, document: NodeId) -> Option<NodeId> {
        if !self.is_document_node(document) { return None; }
        self.children(document)
            .iter()
            .copied()
            .find(|&c| self.is_element(c))
    }

    /// Inclusive ancestry across ordinary children, shadow hosts, and template content hosts.
    pub fn is_host_including_descendant(&self, mut node: NodeId, ancestor: NodeId) -> bool {
        loop {
            if node == ancestor { return true; }
            let parent = self.parent(node).or_else(|| self.shadow_host(node)).or_else(|| {
                self.template_contents.iter().find_map(|(&host, &content)| (content == node).then_some(host))
            });
            let Some(parent) = parent else { return false };
            node = parent;
        }
    }

    /// Check the document's child sequence before inserting a local or foreign node.
    pub fn can_insert_document_child(
        &self, source: Option<&Document>, child: NodeId, reference: Option<NodeId>,
    ) -> bool {
        self.can_insert_document_child_at(DOCUMENT_NODE, source, child, reference)
    }

    /// Check a particular Document node's child sequence before inserting.
    pub fn can_insert_document_child_at(
        &self, document: NodeId, source: Option<&Document>, child: NodeId, reference: Option<NodeId>,
    ) -> bool {
        if !self.is_document_node(document) { return false; }
        let same_document = source.is_none();
        let source = source.unwrap_or(self);
        let inserted = if source.is_document_fragment(child) {
            source.children(child)
        } else {
            std::slice::from_ref(&child)
        };
        let children = self.children(document);
        let index = reference.map_or(children.len(), |reference| {
            children.iter().position(|&node| node == reference).expect("validated reference")
        });
        let existing = |&node: &NodeId| {
            (!(same_document && node == child)).then(|| self.kind(node))
        };
        let mut element = false;
        let mut doctype = false;
        children[..index].iter().filter_map(existing)
            .chain(inserted.iter().map(|&node| source.kind(node)))
            .chain(children[index..].iter().filter_map(existing))
            .all(|kind| match kind {
                NodeKind::Element { .. } if !element => {
                    element = true;
                    true
                }
                NodeKind::Doctype { .. } if !doctype && !element => {
                    doctype = true;
                    true
                }
                NodeKind::Comment { .. } | NodeKind::ProcessingInstruction { .. } => true,
                _ => false,
            })
    }

    /// First HTML head child of the document's HTML root element.
    pub fn head(&self) -> Option<NodeId> {
        let root = self.document_element().filter(|&node| self.is_html_element(node, "html"))?;
        self.children(root).iter().copied().find(|&node| self.is_html_element(node, "head"))
    }

    /// First HTML body or frameset child of the document's HTML root element.
    pub fn body(&self) -> Option<NodeId> {
        let root = self.document_element().filter(|&node| self.is_html_element(node, "html"))?;
        self.children(root).iter().copied()
            .find(|&node| self.is_html_element(node, "body") || self.is_html_element(node, "frameset"))
    }

    fn title_element(&self, root: NodeId) -> Option<NodeId> {
        if self.element_namespace(root) == Some(&Namespace::Svg) && self.element_name(root) == Some("svg") {
            self.children(root).iter().copied().find(|&child| {
                self.element_namespace(child) == Some(&Namespace::Svg) && self.element_name(child) == Some("title")
            })
        } else {
            self.get_elements_by_tag_name_in_tree(root, "title").into_iter().find(|&id| self.is_html_element(id, "title"))
        }
    }

    pub fn document_title(&self) -> String {
        self.document_title_in(DOCUMENT_NODE)
    }

    /// Title text from a particular Document node in this arena.
    pub fn document_title_in(&self, document: NodeId) -> String {
        let Some(title) = self.document_element_in(document).and_then(|root| self.title_element(root)) else {
            return String::new();
        };
        self.child_text_content(title).split(['\t', '\n', '\x0c', '\r', ' '])
            .filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
    }

    /// Update the document title and return whether its element was written.
    pub fn set_document_title(&mut self, text: &str) -> bool {
        self.set_document_title_in(DOCUMENT_NODE, text)
    }

    /// Update the title inside a particular Document node in this arena.
    pub fn set_document_title_in(&mut self, document: NodeId, text: &str) -> bool {
        let Some(root) = self.document_element_in(document) else { return false };
        let svg = self.element_namespace(root) == Some(&Namespace::Svg) && self.element_name(root) == Some("svg");
        if !svg && self.element_namespace(root) != Some(&Namespace::Html) {
            return false;
        }
        let title = if let Some(title) = self.title_element(root) {
            title
        } else if svg {
            let title = self.create_element("title", Namespace::Svg);
            self.insert_before(root, title, self.children(root).first().copied());
            title
        } else if let Some(head) = self.children(root).iter().copied().find(|&child| self.is_html_element(child, "head")) {
            let title = self.create_element("title", Namespace::Html);
            self.append_child(head, title);
            title
        } else {
            return false;
        };
        self.set_text_content(title, text);
        true
    }
}

#[cfg(test)]
mod nonce_tests {
    use super::*;

    #[test]
    fn response_policy_hides_existing_and_inherited_nonces_including_shadow_trees() {
        let mut doc = Document::new();
        let host = doc.create_element("div", Namespace::Html);
        doc.append_child(DOCUMENT_NODE, host);
        let root = doc.attach_shadow(host, crate::ShadowOptions {
            mode: crate::ShadowMode::Closed, delegates_focus: false,
            clonable: false, serializable: false, manual_slot_assignment: false,
        }, false).unwrap();
        let style = doc.create_element("style", Namespace::Html);
        doc.set_attribute(style, "nonce", "original");
        doc.append_child(root, style);
        assert_eq!(doc.content_attribute(style, "nonce"), Some("original"));
        doc.set_policy(crate::Policy::response("https://example.org/", &[
            ("Content-Security-Policy".into(), "style-src 'nonce-original'".into()),
        ]));
        assert_eq!(doc.content_attribute(style, "nonce"), Some(""));
        assert_eq!(doc.nonce(style), Some("original"));
        let mut child = Document::new();
        child.set_policy(doc.policy.inherited());
        let group = child.create_element("svg", Namespace::Svg);
        let script = child.create_element("script", Namespace::Svg);
        child.set_attribute(script, "nonce", "svg");
        child.append_child(group, script);
        assert_eq!(child.content_attribute(script, "nonce"), Some("svg"));
        child.append_child(DOCUMENT_NODE, group);
        assert_eq!(child.content_attribute(script, "nonce"), Some(""));
        assert_eq!(child.nonce(script), Some("svg"));
        let copy = child.clone_node(script, false);
        assert_eq!(child.content_attribute(copy, "nonce"), Some(""));
        assert_eq!(child.nonce(copy), Some("svg"));
    }
}
