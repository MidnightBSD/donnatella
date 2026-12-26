//! Table and select insertion modes.

use super::*;
use crate::tokenizer::Token;

impl TreeBuilder {
    fn in_table_scope(&self, targets: &[&str]) -> bool {
        for &node in self.stack.iter().rev() {
            if self.is_html_element(node) {
                let name = self.doc.element_name(node).unwrap_or("");
                if targets.contains(&name) {
                    return true;
                }
                if matches!(name, "html" | "table" | "template") {
                    return false;
                }
            }
        }
        false
    }

    pub fn in_table(&mut self, tok: Token) {
        match tok {
            Token::Character(s) => {
                self.pending_table_text.push_str(&s);
                self.mode = InsertionMode::InTableText;
            }
            Token::Comment(s) => self.insert_comment(&s),
            Token::Doctype { .. } => {}
            Token::StartTag {
                name,
                attributes,
                self_closing,
            } => match name.as_str() {
                "caption" => {
                    self.clear_stack_to_table_context();
                    self.insert_element("caption", &attributes);
                    self.mode = InsertionMode::InCaption;
                }
                "colgroup" => {
                    self.clear_stack_to_table_context();
                    self.insert_element("colgroup", &attributes);
                    self.mode = InsertionMode::InColumnGroup;
                }
                "col" => {
                    self.clear_stack_to_table_context();
                    self.insert_element("colgroup", &[]);
                    self.mode = InsertionMode::InColumnGroup;
                    self.process(Token::StartTag {
                        name,
                        attributes,
                        self_closing,
                    });
                }
                "tbody" | "tfoot" | "thead" => {
                    self.clear_stack_to_table_context();
                    self.insert_element(&name, &attributes);
                    self.mode = InsertionMode::InTableBody;
                }
                "td" | "th" | "tr" => {
                    self.clear_stack_to_table_context();
                    self.insert_element("tbody", &[]);
                    self.mode = InsertionMode::InTableBody;
                    self.process(Token::StartTag {
                        name,
                        attributes,
                        self_closing,
                    });
                }
                "table" => {
                    if self.in_table_scope(&["table"]) {
                        self.pop_until("table");
                        self.reset_insertion_mode();
                        self.process(Token::StartTag {
                            name,
                            attributes,
                            self_closing,
                        });
                    }
                }
                "style" | "script" => {
                    self.generic_rawtext(&name, &attributes, name == "script");
                }
                "input" => {
                    let hidden = attributes
                        .iter()
                        .any(|(n, v)| n == "type" && v.eq_ignore_ascii_case("hidden"));
                    if hidden {
                        self.insert_void("input", &attributes);
                    } else {
                        self.foster = true;
                        self.in_body(Token::StartTag {
                            name,
                            attributes,
                            self_closing,
                        });
                        self.foster = false;
                    }
                }
                "form" => {
                    let id = self.insert_element("form", &attributes);
                    self.form = Some(id);
                }
                _ => {
                    self.foster = true;
                    self.in_body(Token::StartTag {
                        name,
                        attributes,
                        self_closing,
                    });
                    self.foster = false;
                }
            },
            Token::EndTag { name } => match name.as_str() {
                "table" => {
                    if self.in_table_scope(&["table"]) {
                        self.pop_until("table");
                        self.reset_insertion_mode();
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot"
                | "th" | "thead" | "tr" => {}
                _ => {
                    self.foster = true;
                    self.in_body(Token::EndTag { name });
                    self.foster = false;
                }
            },
            Token::Eof => {
                self.in_body(Token::Eof);
            }
        }
    }

    pub fn in_table_text(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) => {
                if s.chars().any(|c| !is_ws_char(c)) {
                    let pending = std::mem::take(&mut self.pending_table_text);
                    if !pending.is_empty() {
                        self.foster = true;
                        self.insert_text(&pending);
                        self.foster = false;
                    }
                    self.mode = InsertionMode::InTable;
                    self.process(tok);
                } else {
                    self.pending_table_text.push_str(s);
                }
            }
            _ => {
                let pending = std::mem::take(&mut self.pending_table_text);
                if !pending.is_empty() {
                    if pending.chars().all(is_ws_char) {
                        self.insert_text(&pending);
                    } else {
                        self.foster = true;
                        self.insert_text(&pending);
                        self.foster = false;
                    }
                }
                self.mode = InsertionMode::InTable;
                self.process(tok);
            }
        }
    }

    pub fn in_caption(&mut self, tok: Token) {
        match &tok {
            Token::StartTag { name, .. }
                if matches!(
                    name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead"
                        | "tr"
                ) =>
            {
                if self.in_table_scope(&["caption"]) {
                    self.generate_implied_end_tags(None);
                    self.pop_until("caption");
                    self.clear_afe_to_marker();
                    self.mode = InsertionMode::InTable;
                    self.process(tok.clone());
                }
            }
            Token::EndTag { name } if name == "caption" => {
                if self.in_table_scope(&["caption"]) {
                    self.generate_implied_end_tags(None);
                    self.pop_until("caption");
                    self.clear_afe_to_marker();
                    self.mode = InsertionMode::InTable;
                }
            }
            Token::EndTag { name } if name == "table" => {
                if self.in_table_scope(&["caption"]) {
                    self.generate_implied_end_tags(None);
                    self.pop_until("caption");
                    self.clear_afe_to_marker();
                    self.mode = InsertionMode::InTable;
                    self.process(tok.clone());
                }
            }
            Token::EndTag { name }
                if matches!(
                    name.as_str(),
                    "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th"
                        | "thead" | "tr"
                ) => {}
            _ => {
                self.in_body(tok);
            }
        }
    }

    pub fn in_column_group(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) if s.chars().all(is_ws_char) => {
                let s = s.clone();
                self.insert_text(&s);
            }
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment(&s);
            }
            Token::Doctype { .. } => {}
            Token::StartTag {
                name, attributes, ..
            } if name == "html" => {
                let attrs = attributes.clone();
                self.merge_attrs_on_html(&attrs);
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "col" => {
                let attrs = attributes.clone();
                self.insert_void(name, &attrs);
            }
            Token::EndTag { name } if name == "colgroup" => {
                if self
                    .current_node()
                    .and_then(|c| self.doc.element_name(c))
                    == Some("colgroup")
                {
                    self.stack.pop();
                    self.mode = InsertionMode::InTable;
                }
            }
            Token::EndTag { name } if name == "col" => {}
            _ => {
                if self
                    .current_node()
                    .and_then(|c| self.doc.element_name(c))
                    == Some("colgroup")
                {
                    self.stack.pop();
                    self.mode = InsertionMode::InTable;
                    self.process(tok);
                }
            }
        }
    }

    pub fn in_table_body(&mut self, tok: Token) {
        match &tok {
            // whitespace between rows is not foster-parented out of the table
            Token::Character(s) if s.chars().all(is_ws_char) => {}
            Token::StartTag {
                name, attributes, ..
            } if name == "tr" => {
                self.clear_stack_to_table_body_context();
                let attrs = attributes.clone();
                self.insert_element("tr", &attrs);
                self.mode = InsertionMode::InRow;
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "th" || name == "td" => {
                self.clear_stack_to_table_body_context();
                self.insert_element("tr", &[]);
                self.mode = InsertionMode::InRow;
                self.process(tok.clone());
            }
            Token::EndTag { name } if matches!(name.as_str(), "tbody" | "tfoot" | "thead") => {
                if self.in_table_scope(&[name]) {
                    self.close_row_group();
                }
            }
            Token::StartTag { name, .. }
                if matches!(name.as_str(), "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead") =>
            {
                if self.in_table_scope(&["tbody", "tfoot", "thead"]) {
                    self.close_row_group();
                    self.process(tok.clone());
                }
            }
            Token::EndTag { name } if name == "table" => {
                if self.in_table_scope(&["tbody", "tfoot", "thead"]) {
                    self.close_row_group();
                    self.process(tok.clone());
                }
            }
            Token::EndTag { name }
                if matches!(
                    name.as_str(),
                    "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr"
                ) => {}
            _ => self.in_table(tok),
        }
    }

    fn close_row_group(&mut self) {
        self.clear_stack_to_table_body_context();
        self.stack.pop();
        self.mode = InsertionMode::InTable;
    }

    pub fn in_row(&mut self, tok: Token) {
        match &tok {
            // whitespace between cells stays in the row (must not drop the
            // mode back to "in table", which would imply a new tbody per cell)
            Token::Character(s) if s.chars().all(is_ws_char) => {}
            Token::StartTag {
                name, attributes, ..
            } if name == "th" || name == "td" => {
                self.clear_stack_to_table_row_context();
                let attrs = attributes.clone();
                let id = self.insert_element(name, &attrs);
                self.mode = InsertionMode::InCell;
                self.afe.push(AfeEntry {
                    node: id,
                    marker: true,
                });
            }
            Token::EndTag { name } if name == "tr" => {
                if self.in_table_scope(&["tr"]) {
                    self.clear_stack_to_table_row_context();
                    self.pop_until("tr");
                    self.mode = InsertionMode::InTableBody;
                }
            }
            Token::StartTag { name, .. }
                if matches!(
                    name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr"
                ) =>
            {
                if self.in_table_scope(&["tr"]) {
                    self.clear_stack_to_table_row_context();
                    self.pop_until("tr");
                    self.mode = InsertionMode::InTableBody;
                    self.process(tok.clone());
                }
            }
            Token::EndTag { name }
                if matches!(name.as_str(), "table" | "tbody" | "tfoot" | "thead") =>
            {
                if self.in_table_scope(&["tr"])
                    && (name == "table" || self.in_table_scope(&[name]))
                {
                    self.clear_stack_to_table_row_context();
                    self.pop_until("tr");
                    self.mode = InsertionMode::InTableBody;
                    self.process(tok.clone());
                }
            }
            Token::EndTag { name }
                if matches!(
                    name.as_str(),
                    "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th"
                ) => {}
            _ => {
                self.in_table(tok);
            }
        }
    }

    pub fn in_cell(&mut self, tok: Token) {
        match &tok {
            Token::StartTag { name, .. }
                if matches!(
                    name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead"
                        | "tr"
                ) =>
            {
                if self.in_table_scope(&["td", "th"]) {
                    self.close_cell();
                    self.process(tok.clone());
                }
            }
            Token::EndTag { name } if name == "td" || name == "th" => {
                if self.in_table_scope(&[name]) {
                    self.close_cell();
                }
            }
            Token::EndTag { name }
                if matches!(name.as_str(), "body" | "caption" | "col" | "colgroup" | "html") => {}
            Token::EndTag { name }
                if matches!(name.as_str(), "table" | "tbody" | "tfoot" | "thead" | "tr") =>
            {
                if self.in_table_scope(&[name]) && self.in_table_scope(&["td", "th"]) {
                    self.close_cell();
                    self.process(tok.clone());
                }
            }
            _ => {
                self.in_body(tok);
            }
        }
    }

    pub fn close_cell(&mut self) {
        self.generate_implied_end_tags(None);
        while let Some(cur) = self.current_node() {
            let en = self.doc.element_name(cur).unwrap_or("");
            self.stack.pop();
            if en == "td" || en == "th" {
                break;
            }
        }
        self.clear_afe_to_marker();
        self.mode = InsertionMode::InRow;
    }

    pub fn in_select(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) => {
                let s = s.clone();
                self.insert_text(&s);
            }
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment(&s);
            }
            Token::Doctype { .. } => {}
            Token::StartTag {
                name, attributes, ..
            } if name == "html" => {
                let attrs = attributes.clone();
                self.merge_attrs_on_html(&attrs);
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "option" => {
                if self
                    .current_node()
                    .and_then(|c| self.doc.element_name(c))
                    == Some("option")
                {
                    self.stack.pop();
                }
                let attrs = attributes.clone();
                self.insert_element(name, &attrs);
            }
            Token::StartTag {
                name, attributes, ..
            } if name == "optgroup" => {
                if self
                    .current_node()
                    .and_then(|c| self.doc.element_name(c))
                    == Some("option")
                {
                    self.stack.pop();
                }
                let attrs = attributes.clone();
                self.insert_element(name, &attrs);
            }
            Token::StartTag { name, .. }
                if matches!(name.as_str(), "input" | "keygen" | "textarea") =>
            {
                if self.in_scope(&["select"]) {
                    self.act_end_select();
                    self.process(tok.clone());
                }
            }
            Token::StartTag {
                name, attributes, ..
            } if matches!(name.as_str(), "script" | "style") => {
                let attrs = attributes.clone();
                self.generic_rawtext(name, &attrs, name == "script");
            }
            Token::EndTag { name } if name == "option" => {
                if self
                    .current_node()
                    .and_then(|c| self.doc.element_name(c))
                    == Some("option")
                {
                    self.stack.pop();
                }
            }
            Token::EndTag { name } if name == "optgroup" => {
                if self
                    .current_node()
                    .and_then(|c| self.doc.element_name(c))
                    == Some("option")
                {
                    self.stack.pop();
                }
                if self
                    .current_node()
                    .and_then(|c| self.doc.element_name(c))
                    == Some("optgroup")
                {
                    self.stack.pop();
                }
            }
            Token::EndTag { name } if name == "select" => {
                if self.in_scope(&["select"]) {
                    self.act_end_select();
                }
            }
            Token::Eof => {
                self.in_body(Token::Eof);
            }
            _ => {}
        }
    }

    pub fn act_end_select(&mut self) {
        self.pop_until("select");
        self.reset_insertion_mode();
    }

    pub fn in_select_in_table(&mut self, tok: Token) {
        match &tok {
            Token::StartTag { name, .. }
                if matches!(
                    name.as_str(),
                    "caption" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "td" | "th"
                ) =>
            {
                if self.in_scope(&["select"]) {
                    self.act_end_select();
                    self.process(tok.clone());
                }
            }
            Token::EndTag { name }
                if matches!(
                    name.as_str(),
                    "caption" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "td" | "th"
                ) =>
            {
                if self.in_scope(&["select"]) {
                    self.act_end_select();
                    self.process(tok.clone());
                }
            }
            _ => self.in_select(tok),
        }
    }
}
