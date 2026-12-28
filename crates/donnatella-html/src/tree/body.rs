//! "in body", "after body" and "after after body" insertion modes.

use super::*;
use crate::tokenizer::Token;
use donnatella_dom::Namespace;

impl TreeBuilder {
    pub fn in_body(&mut self, tok: Token) {
        match tok {
            Token::Character(s) => {
                if s.chars().any(|ch| !is_ws_char(ch)) {
                    self.frameset_ok = false;
                }
                self.reconstruct_afe();
                self.insert_text(&s);
            }
            Token::Comment(s) => self.insert_comment(&s),
            Token::Doctype { .. } => {}
            // `process` passes these on as comment tokens
            Token::ProcessingInstruction { .. } => {}
            Token::StartTag {
                name,
                attributes,
                self_closing,
            } => {
                let attrs = attributes.clone();
                self.in_body_start(&name, &attrs, self_closing);
            }
            Token::EndTag { name } => {
                self.in_body_end(&name);
            }
            Token::Eof => {
                self.mode = InsertionMode::AfterAfterBody;
            }
        }
    }

    fn in_body_start(&mut self, name: &str, attrs: &[(String, String)], self_closing: bool) {
        if matches!(name, "applet" | "area" | "br" | "button" | "dd" | "dt" | "embed" | "hr"
            | "iframe" | "img" | "keygen" | "li" | "listing" | "marquee" | "object" | "pre" | "select"
            | "table" | "textarea" | "wbr" | "xmp")
            || name == "input" && !attrs.iter().any(|(key, value)| {
                key == "type" && value.eq_ignore_ascii_case("hidden")
            })
        {
            self.frameset_ok = false;
        }
        match name {
            "body" | "caption" | "col" | "colgroup" | "frame" | "frameset" | "head" | "tbody"
            | "td" | "tfoot" | "th" | "thead" | "tr" if !self.template_modes.is_empty() => {}
            "html" => self.merge_attrs_on_html(attrs),
            "body" => {
                self.frameset_ok = false;
                if let Some(body) = self.doc.body().filter(|&node| self.doc.is_html_element(node, "body")) {
                    for (n, v) in attrs {
                        if !self.doc.has_attribute(body, n) {
                            self.doc.set_attribute(body, n, v);
                        }
                    }
                }
            }
            "base" | "basefont" | "bgsound" | "link" | "meta" => {
                self.insert_void(name, attrs);
            }
            "title" => self.generic_rcdata(name, attrs),
            "style" | "script" => {
                self.generic_rawtext(name, attrs, name == "script")
            }
            "noscript" => {
                if self.doc.scripting_enabled {
                    self.generic_rawtext(name, attrs, false);
                } else {
                    self.insert_element(name, attrs);
                }
            }
            "frameset" => {
                if !self.frameset_ok {
                    return;
                }
                if let &[html, body, ..] = self.stack.as_slice() {
                    if self.doc.is_html_element(html, "html") && self.doc.is_html_element(body, "body") {
                        self.doc.remove_child(html, body);
                        self.stack.truncate(1);
                        self.insert_element(name, attrs);
                        self.mode = InsertionMode::InFrameset;
                    }
                }
            }
            n if BLOCK_CLOSES_P.contains(&n) => {
                self.close_p();
                self.insert_element(name, attrs);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.close_p();
                if let Some(cur) = self.current_node() {
                    if let Some(cn) = self.doc.element_name(cur) {
                        if cn.len() == 2
                            && cn.starts_with('h')
                            && (b'1'..=b'6').contains(&cn.as_bytes()[1])
                        {
                            self.stack.pop();
                        }
                    }
                }
                self.insert_element(name, attrs);
            }
            "pre" | "listing" => {
                self.close_p();
                self.insert_element(name, attrs);
            }
            "isindex" if self.parser_mode == ParserMode::Html4 => {
                let in_template = self
                    .stack
                    .iter()
                    .any(|&id| self.doc.element_name(id) == Some("template"));
                if self.form.is_some() && !in_template {
                    return;
                }
                self.close_p();
                let form_attrs: Vec<_> = attrs
                    .iter()
                    .filter(|(n, _)| n == "action")
                    .cloned()
                    .collect();
                let form = self.insert_element("form", &form_attrs);
                if !in_template {
                    self.form = Some(form);
                }
                self.insert_void("hr", &[]);
                self.insert_element("label", &[]);
                let prompt = attrs
                    .iter()
                    .find(|(n, _)| n == "prompt")
                    .map(|(_, v)| v.as_str())
                    .unwrap_or("This is a searchable index. Enter search keywords: ");
                self.insert_text(prompt);
                let mut input_attrs: Vec<_> = attrs
                    .iter()
                    .filter(|(n, _)| !matches!(n.as_str(), "name" | "action" | "prompt"))
                    .cloned()
                    .collect();
                input_attrs.push(("name".into(), "isindex".into()));
                let input = self.insert_void("input", &input_attrs);
                self.doc.mark_legacy_isindex(input);
                self.pop_until("label");
                self.insert_void("hr", &[]);
                self.pop_until("form");
                if !in_template {
                    self.form = None;
                }
            }
            "form" => {
                let in_template = !self.template_modes.is_empty();
                if self.form.is_some() && !in_template {
                    return;
                }
                self.close_p();
                let id = self.insert_element(name, attrs);
                if !in_template {
                    self.form = Some(id);
                }
            }
            "li" | "dd" | "dt" => {
                let previous_items: &[&str] = if name == "li" { &["li"] } else { &["dd", "dt"] };
                self.close_list_item(previous_items);
                self.close_p();
                self.insert_element(name, attrs);
            }
            "plaintext" => {
                self.close_p();
                self.insert_element(name, attrs);
                self.tok.set_rawtext_mode(name, false, false, true);
                self.original_mode = self.mode;
                self.mode = InsertionMode::Text;
                self.text_tag = name.to_string();
            }
            "button" => {
                if self.in_button_scope("button") {
                    self.generate_implied_end_tags(None);
                    self.pop_until("button");
                }
                self.reconstruct_afe();
                self.insert_element(name, attrs);
            }
            "a" => {
                if let Some(index) = self.active_formatting_index("a") {
                    let old_anchor = self.afe[index].node;
                    self.adopt_misnested_formatting("a");
                    self.afe.retain(|entry| entry.marker || entry.node != old_anchor);
                    self.stack.retain(|&node| node != old_anchor);
                }
                self.reconstruct_afe();
                self.insert_formatting_element(name, attrs);
            }
            "nobr" => {
                self.reconstruct_afe();
                if self.in_scope(&["nobr"]) {
                    self.adopt_misnested_formatting("nobr");
                    self.reconstruct_afe();
                }
                self.insert_formatting_element(name, attrs);
            }
            n if FORMATTING.contains(&n) => {
                self.reconstruct_afe();
                self.insert_formatting_element(name, attrs);
            }
            "applet" | "marquee" | "object" => {
                self.reconstruct_afe();
                let id = self.insert_element(name, attrs);
                self.afe.push(AfeEntry {
                    node: id,
                    marker: true,
                });
            }
            "table" => {
                if self.doc.quirks_mode != QuirksMode::Quirks {
                    self.close_p();
                }
                self.insert_element(name, attrs);
                self.mode = InsertionMode::InTable;
            }
            "hr" => {
                self.close_p();
                if self.parser_mode == ParserMode::Html5 && self.in_scope(&["select"]) {
                    self.generate_implied_end_tags(None);
                }
                self.insert_void(name, attrs);
            }
            "input" if self.parser_mode == ParserMode::Html5 => {
                if self.select_fragment {
                    return;
                }
                if self.in_scope(&["select"]) {
                    self.pop_until("select");
                }
                self.reconstruct_afe();
                self.insert_void(name, attrs);
            }
            n if VOID.contains(&n) => {
                self.reconstruct_afe();
                self.insert_void(name, attrs);
            }
            "image" => {
                self.reconstruct_afe();
                self.insert_void("img", attrs);
            }
            "textarea" => {
                self.insert_element(name, attrs);
                self.ignore_text_line_feed = true;
                self.tok.set_rawtext_mode(name, false, true, false);
                self.original_mode = self.mode;
                self.mode = InsertionMode::Text;
                self.text_tag = name.to_string();
            }
            "xmp" => {
                self.close_p();
                self.reconstruct_afe();
                self.generic_rawtext(name, attrs, false);
            }
            "iframe" | "noembed" | "noframes" => {
                self.generic_rawtext(name, attrs, false);
            }
            "select" => {
                if self.select_fragment {
                    return;
                }
                if self.in_scope(&["select"]) {
                    self.pop_until("select");
                    return;
                }
                self.reconstruct_afe();
                self.insert_element(name, attrs);
                if self.parser_mode == ParserMode::Html4 {
                    self.reset_insertion_mode();
                }
            }
            "optgroup" | "option" => {
                if self.parser_mode == ParserMode::Html5 && self.in_scope(&["select"]) {
                    self.generate_implied_end_tags((name == "option").then_some("optgroup"));
                } else if self
                    .current_node()
                    .and_then(|c| self.doc.element_name(c))
                    == Some("option")
                {
                    self.stack.pop();
                }
                self.reconstruct_afe();
                self.insert_element(name, attrs);
            }
            "rb" | "rtc" | "rp" | "rt" => {
                if self.in_scope(&["ruby"]) {
                    let except = matches!(name, "rp" | "rt").then_some("rtc");
                    self.generate_implied_end_tags(except);
                }
                self.insert_element(name, attrs);
            }
            "math" => {
                self.reconstruct_afe();
                self.insert_foreign(name, Namespace::MathMl, attrs, self_closing);
            }
            "svg" => {
                self.reconstruct_afe();
                self.insert_foreign(name, Namespace::Svg, attrs, self_closing);
            }
            _ => {
                self.reconstruct_afe();
                self.insert_element(name, attrs);
            }
        }
    }

    fn close_list_item(&mut self, previous_items: &[&str]) {
        for &id in self.stack.iter().rev() {
            if self.is_html_element(id) {
                let name = self.doc.element_name(id).unwrap_or("");
                if let Some(&target) = previous_items.iter().find(|&&target| target == name) {
                    self.generate_implied_end_tags(Some(target));
                    self.pop_until(target);
                    return;
                }
                if matches!(name, "address" | "div" | "p") {
                    continue;
                }
            }
            if self.is_special(id) {
                return;
            }
        }
    }

    fn in_body_end(&mut self, name: &str) {
        match name {
            "body" => {
                if self.in_scope(&["body"]) {
                    self.mode = InsertionMode::AfterBody;
                }
            }
            "html" => {
                if self.in_scope(&["body"]) {
                    self.mode = InsertionMode::AfterBody;
                }
            }
            n if (BLOCK_CLOSES_P.contains(&n) && n != "p")
                || matches!(n, "button" | "listing" | "pre" | "select") =>
            {
                if n == "select" && self.select_fragment {
                    return;
                }
                if self.in_scope(&[n]) {
                    self.generate_implied_end_tags(None);
                    self.pop_until(n);
                }
            }
            "form" => {
                if !self.template_modes.is_empty() {
                    if self.in_scope(&["form"]) {
                        self.generate_implied_end_tags(None);
                        self.pop_until("form");
                    }
                } else if let Some(form) = self.form.take().filter(|form| {
                    self.stack.iter().rev().take_while(|&&node| node == *form || !self.is_scope_boundary(node))
                        .any(|&node| node == *form)
                }) {
                    self.generate_implied_end_tags(None);
                    self.stack.retain(|&node| node != form);
                }
            }
            "p" => {
                if self.in_button_scope("p") {
                    self.close_p();
                } else {
                    self.insert_element("p", &[]);
                    self.close_p();
                }
            }
            "li" => {
                if self.in_list_item_scope("li") {
                    self.generate_implied_end_tags(Some("li"));
                    self.pop_until("li");
                }
            }
            "dd" | "dt" => {
                if self.in_scope(&[name]) {
                    self.generate_implied_end_tags(Some(name));
                    self.pop_until(name);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let mut found = false;
                for &id in self.stack.iter().rev() {
                    if let Some(en) = self.doc.element_name(id) {
                        if matches!(en, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                            found = true;
                            break;
                        }
                    }
                    if self.is_scope_boundary(id) {
                        break;
                    }
                }
                if found {
                    self.generate_implied_end_tags(None);
                    while let Some(cur) = self.current_node() {
                        let en = self.doc.element_name(cur).unwrap_or("");
                        self.stack.pop();
                        if matches!(en, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
                            break;
                        }
                    }
                }
            }
            n if FORMATTING.contains(&n) => self.adopt_misnested_formatting(n),
            "applet" | "marquee" | "object" => {
                if self.in_scope(&[name]) {
                    self.generate_implied_end_tags(None);
                    self.clear_afe_to_marker();
                    self.pop_until(name);
                }
            }
            "br" => {
                self.reconstruct_afe();
                self.insert_void("br", &[]);
            }
            _ => self.any_other_end_tag(name),
        }
    }

    pub(super) fn any_other_end_tag(&mut self, name: &str) {
        for (index, &node) in self.stack.iter().enumerate().rev() {
            if self.doc.is_html_element(node, name) {
                self.generate_implied_end_tags(Some(name));
                self.stack.truncate(index);
                return;
            }
            if self.is_special(node) {
                return;
            }
        }
    }

    pub fn after_body(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) if s.chars().all(is_ws_char) => {
                let s = s.clone();
                self.in_body(Token::Character(s));
            }
            Token::Comment(s) => {
                let s = s.clone();
                let c = self.comment_node(&s);
                let html = self.stack.first().copied().unwrap_or(donnatella_dom::DOCUMENT_NODE);
                self.doc.append_child(html, c);
            }
            Token::Doctype { .. } => {}
            Token::StartTag {
                name, attributes, ..
            } if name == "html" => {
                let attrs = attributes.clone();
                self.merge_attrs_on_html(&attrs);
            }
            Token::EndTag { name } if name == "html" => {
                self.mode = InsertionMode::AfterAfterBody;
            }
            Token::Eof => {}
            _ => {
                self.mode = InsertionMode::InBody;
                self.process(tok);
            }
        }
    }

    pub fn after_after_body(&mut self, tok: Token) {
        match &tok {
            Token::Character(s) if s.chars().all(is_ws_char) => {
                let s = s.clone();
                self.in_body(Token::Character(s));
            }
            Token::Comment(s) => {
                let s = s.clone();
                self.insert_comment_at_document(&s);
            }
            Token::Doctype { .. } => {}
            Token::Eof => {}
            _ => {
                self.mode = InsertionMode::InBody;
                self.process(tok);
            }
        }
    }
}
