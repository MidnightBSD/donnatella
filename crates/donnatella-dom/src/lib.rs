//! # donnatella-dom
//!
//! Arena-based Document Object Model shared by the HTML/XHTML parsers, the
//! CSS engine, the ECMAScript bindings and the renderer.
//!
//! Nodes live in a flat `Vec` inside [`Document`]; handles are [`NodeId`]s.
//! This crate has no I/O, so it can be unit-tested and
//! reused independently of the rest of the engine.
//!
//! ```
//! use donnatella_dom::{Document, Namespace};
//! let mut doc = Document::new();
//! let html = doc.create_element("html", Namespace::Html);
//! doc.append_child(donnatella_dom::DOCUMENT_NODE, html);
//! let body = doc.create_element("body", Namespace::Html);
//! doc.append_child(html, body);
//! let text = doc.create_text("hello");
//! doc.append_child(body, text);
//! assert_eq!(doc.text_content(body), "hello");
//! ```

mod canvas;
mod dialog;
mod popover;
pub use popover::PopoverMode;
mod directionality;
pub mod document;
mod forms;
mod focus;
mod fragment;
mod gauge;
mod interactive;
mod marquee;
mod microsyntax;
mod mutation;
pub mod node;
pub mod serialize;
mod validation;
mod selection;
mod selectedcontent;
mod shadow;
mod text_track;
mod text_selection;

pub use document::{Document, FrameInitialization, MoveError, SubtreeTransfer, TransferError};
pub use dialog::DialogCloseMode;
pub use directionality::{Directionality, strong_direction};
pub use fragment::{AncestorReveal, IndicatedPart};
pub use focus::AccessKeyCommand;
pub use forms::FormFile;
pub use gauge::{Meter, MeterRegion, Progress};
pub use marquee::{MarqueeBehavior, MarqueeDirection, MarqueeSettings};
pub use mutation::{ChildChange, Mutation, MutationKind};
pub use microsyntax::{ImageMapLength, parse_html_float_list, parse_html_integer, parse_legacy_image_map_lengths};
pub use node::{Attribute, Namespace, Node, NodeId, NodeKind, QuirksMode, DOCUMENT_NODE};
pub use serialize::{debug_tree, is_void, serialize_document, serialize_fragment, serialize_node};
pub use shadow::{ShadowMode, ShadowOptions, ShadowRoot};
pub use text_track::{TextTrackKind, TextTrackMode};
pub use text_selection::{SelectionDirection, SelectionMode, TextSelection, TextSelectionError};
pub use validation::{RangeValidity, SelectOption, TemporalInputKind};

pub use donnatella_policy::{Policy, Sandbox};
