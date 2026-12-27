//! Core DOM node types.
//!
//! The DOM is stored in a flat arena inside [`Document`](crate::Document);
//! nodes refer to each other by [`NodeId`] (an index into the arena). This
//! keeps tree mutation cheap and borrow-checker friendly, and maps well onto
//! a future garbage-collected JS heap.

/// Index of a node in the document arena. Node 0 is always the document node.
pub type NodeId = u32;

/// The document node, always present at index 0.
pub const DOCUMENT_NODE: NodeId = 0;

/// XML namespace identifiers used by the HTML and XHTML parsers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Namespace {
    Html,
    MathMl,
    Svg,
    /// `http://www.w3.org/XML/1998/namespace`
    Xml,
    /// `http://www.w3.org/2000/xmlns/`
    Xmlns,
    /// `http://www.w3.org/1999/xlink`
    Xlink,
    Other(String),
}

impl Namespace {
    pub fn as_str(&self) -> &str {
        match self {
            Namespace::Html => "http://www.w3.org/1999/xhtml",
            Namespace::MathMl => "http://www.w3.org/1998/Math/MathML",
            Namespace::Svg => "http://www.w3.org/2000/svg",
            Namespace::Xml => "http://www.w3.org/XML/1998/namespace",
            Namespace::Xmlns => "http://www.w3.org/2000/xmlns/",
            Namespace::Xlink => "http://www.w3.org/1999/xlink",
            Namespace::Other(s) => s.as_str(),
        }
    }
}

/// A single attribute on an element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    /// Local name (lowercased for HTML elements).
    pub name: String,
    /// Namespace prefix, if any (e.g. `xlink` in `xlink:href`).
    pub prefix: Option<String>,
    /// Namespace of the attribute, if resolved.
    pub namespace: Option<Namespace>,
    pub value: String,
}

/// The kind (and kind-specific payload) of a node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// An arena slot whose node has moved to another document. IDs are never reused.
    Transferred,
    Document,
    Doctype {
        name: String,
        public_id: Option<String>,
        system_id: Option<String>,
        force_quirks: bool,
    },
    Element {
        /// Tag name; lowercased for HTML elements, case-preserved for XML.
        name: String,
        /// Namespace prefix of the element's qualified name, if present.
        prefix: Option<String>,
        namespace: Namespace,
        attributes: Vec<Attribute>,
        /// True for XML self-closing elements (`<br/>` in XHTML).
        self_closing: bool,
    },
    Text {
        data: String,
    },
    Cdata {
        data: String,
    },
    Comment {
        data: String,
    },
    ProcessingInstruction {
        target: String,
        data: String,
    },
}

impl NodeKind {
    pub fn is_element(&self) -> bool {
        matches!(self, NodeKind::Element { .. })
    }
}

/// A node in the arena: its kind plus tree links.
#[derive(Clone, Debug)]
pub struct Node {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
}

/// How the document was parsed (affects CSS compatibility mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuirksMode {
    NoQuirks,
    Quirks,
    LimitedQuirks,
}
