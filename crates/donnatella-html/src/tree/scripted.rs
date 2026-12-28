//! Tree construction that yields to the script runner at a script end tag.

use super::{document_builder, InsertionMode, ParserMode, TreeBuilder};
use crate::Token;
use donnatella_dom::{Document, Namespace, NodeId, DOCUMENT_NODE};

#[derive(Debug, PartialEq, Eq)]
pub enum ParseProgress {
    Script(NodeId),
    InsertionPoint,
    Complete,
}

type SegmentHook = Box<dyn FnMut(&mut Document, NodeId)>;

/// Keeps the tokenizer and open elements across script calls. The caller
/// owns the live document between calls, so scripts can inspect or mutate it.
pub struct ScriptedParser {
    builder: Box<TreeBuilder>,
    insertion_points: Vec<usize>,
    after_segment: Option<SegmentHook>,
}

impl ScriptedParser {
    pub fn new(input: &str, mode: ParserMode) -> (Self, Document) {
        let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
        let mut builder = document_builder(input, mode, true);
        let document = std::mem::take(&mut builder.doc);
        (
            Self {
                builder: Box::new(builder),
                insertion_points: Vec::new(),
                after_segment: None,
            },
            document,
        )
    }

    /// Apply embedding state to new nodes before scripts observe this segment.
    pub fn after_segment(&mut self, hook: impl FnMut(&mut Document, NodeId) + 'static) {
        self.after_segment = Some(Box::new(hook));
    }

    pub fn enter_script(&mut self) {
        self.insertion_points.push(self.builder.tok.position());
    }

    pub fn leave_script(&mut self) {
        self.insertion_points
            .pop()
            .expect("active parser insertion point");
    }

    /// Queue markup immediately before the current insertion point.
    pub fn insert(&mut self, markup: &str) -> bool {
        let Some(&position) = self.insertion_points.last() else {
            return false;
        };
        let added = self.builder.tok.insert(position, markup);
        for point in &mut self.insertion_points {
            *point += added;
        }
        true
    }

    pub fn advance(&mut self, document: &mut Document) -> ParseProgress {
        std::mem::swap(&mut self.builder.doc, document);
        self.discard_transferred_targets();
        let doc = &mut self.builder.doc;
        let first_node = doc.node_count();
        let first_version = doc.tree_version();
        let was_parsing = doc.begin_selectedcontent_parsing();
        let open_select = self
            .builder
            .stack
            .iter()
            .rev()
            .copied()
            .find(|&node| doc.is_html_element(node, "select"));
        let progress = self.advance_builder();
        let doc = &mut self.builder.doc;
        let changed_select = open_select.filter(|_| doc.tree_version() != first_version);
        doc.finish_selectedcontent_parser_segment(
            DOCUMENT_NODE,
            first_node,
            was_parsing,
            changed_select,
        );
        std::mem::swap(&mut self.builder.doc, document);
        if let Some(hook) = self.after_segment.as_mut() {
            hook(document, first_node as NodeId);
        }
        progress
    }

    fn discard_transferred_targets(&mut self) {
        let builder = self.builder.as_mut();
        let live = |node| builder.doc.is_live_node(node);
        builder.head = builder.head.filter(|&node| live(node));
        builder.form = builder.form.filter(|&node| live(node));
        let usable = |node| {
            live(node)
                && builder
                    .redirected_templates
                    .get(&node)
                    .is_none_or(|&target| live(target))
        };
        builder.afe.retain(|entry| usable(entry.node));
        let previous_count = builder.stack.len();
        builder.stack.retain(|&node| usable(node));
        builder
            .redirected_templates
            .retain(|&node, target| live(node) && live(*target));
        if builder.stack.len() == previous_count {
            return;
        }
        // Cross-document adoption replaces local arena entries. Resume in
        // the surviving local context.
        builder.template_modes = builder
            .stack
            .iter()
            .filter(|&&node| builder.doc.is_html_element(node, "template"))
            .map(|_| InsertionMode::InTemplate)
            .collect();
        if builder.stack.is_empty() {
            builder.mode = InsertionMode::BeforeHtml;
        } else {
            builder.reset_insertion_mode();
        }
    }

    fn advance_builder(&mut self) -> ParseProgress {
        let builder = self.builder.as_mut();
        loop {
            builder.tok.foreign_content = builder.current_foreign();
            let token = match self.insertion_points.last() {
                Some(&end) => match builder.tok.next_token_before(end) {
                    Some(token) => token,
                    None => return ParseProgress::InsertionPoint,
                },
                None => builder.tok.next_token(),
            };
            if token == Token::Eof {
                builder.finish();
                return ParseProgress::Complete;
            }
            let script = match &token {
                Token::EndTag { name } if name == "script" => {
                    builder.current_node().filter(|&node| {
                        builder.doc.element_name(node) == Some("script")
                            && match builder.doc.element_namespace(node) {
                                Some(Namespace::Html) => builder.mode == InsertionMode::Text,
                                Some(Namespace::Svg) => true,
                                _ => false,
                            }
                    })
                }
                _ => None,
            };
            let svg_self_closing_script = matches!(&token, Token::StartTag { name, self_closing: true, .. }
            if name == "script" && builder.current_node().is_some_and(|node| {
                builder.doc.element_namespace(node) == Some(&Namespace::Svg)
            }));
            let next_node = builder.doc.node_count() as NodeId;
            builder.process(token);
            if let Some(script) = script.or_else(|| {
                (svg_self_closing_script
                    && builder.doc.is_live_node(next_node)
                    && builder.doc.element_namespace(next_node) == Some(&Namespace::Svg)
                    && builder.doc.element_name(next_node) == Some("script"))
                .then_some(next_node)
            }) {
                if builder.doc.is_connected(script) {
                    return ParseProgress::Script(script);
                }
            }
        }
    }
}
