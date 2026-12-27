//! "in body", "after body" and "after after body" insertion modes.

use super::*;
use crate::tokenizer::Token;
use donnatella_dom::Namespace;

// HTML's special elements stop the start-tag scan except address, div, and p.
// This set is broader than the default element-in-scope boundaries.
#[rustfmt::skip]
const LIST_ITEM_START_BOUNDARIES: &[&str] = &[
    "applet", "area", "article", "aside", "base", "basefont", "bgsound", "blockquote", "body", "br",
    "button", "caption", "center", "col", "colgroup", "dd", "details", "dir", "dl", "dt", "embed",
    "fieldset", "figcaption", "figure", "footer", "form", "frame", "frameset", "h1", "h2", "h3",
    "h4", "h5", "h6", "head", "header", "hgroup", "hr", "html", "iframe", "img", "input", "keygen",
    "li", "link", "listing", "main", "marquee", "menu", "meta", "nav", "noembed", "noframes",
    "noscript", "object", "ol", "param", "plaintext", "pre", "script", "search", "section",
    "select", "source", "style", "summary", "table", "tbody", "td", "template", "textarea",
    "tfoot", "th", "thead", "title", "tr", "track", "ul", "wbr", "xmp",
];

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
                if let Some(body) = self.doc.body() {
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
                if let Some(pos) = self.afe.iter().rposition(|e| {
                    !e.marker && self.doc.element_name(e.node) == Some("a")
                }) {
                    self.generate_implied_end_tags(None);
                    self.pop_until("a");
                    self.afe.truncate(pos);
                }
                self.reconstruct_afe();
                let id = self.insert_element(name, attrs);
                self.afe.push(AfeEntry {
                    node: id,
                    marker: false,
                });
            }
            n if FORMATTING.contains(&n) => {
                self.reconstruct_afe();
                let id = self.insert_element(name, attrs);
                self.afe.push(AfeEntry {
                    node: id,
                    marker: false,
                });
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
                self.close_p();
                self.insert_element(name, attrs);
                self.mode = InsertionMode::InTable;
            }
            "hr" => {
                self.close_p();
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
                self.reconstruct_afe();
                self.insert_element(name, attrs);
                self.mode = if self
                    .stack
                    .iter()
                    .any(|&i| self.doc.element_name(i) == Some("table") && self.is_html_element(i))
                {
                    InsertionMode::InSelectInTable
                } else {
                    InsertionMode::InSelect
                };
            }
            "optgroup" | "option" => {
                if self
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
                if LIST_ITEM_START_BOUNDARIES.contains(&name) {
                    return;
                }
            } else if self.is_special(id) {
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
            // note: "p" is in BLOCK_CLOSES_P but has its own end-tag rule
            // below, so it is excluded here
            n if BLOCK_CLOSES_P.contains(&n) && n != "p" => {
                if self.in_scope(&[n]) {
                    self.generate_implied_end_tags(None);
                    self.pop_until(n);
                }
            }
            "form" => {
                let in_template = !self.template_modes.is_empty();
                if (self.form.is_some() || in_template) && self.in_scope(&["form"]) {
                    self.generate_implied_end_tags(None);
                    self.pop_until("form");
                    if !in_template {
                        self.form = None;
                    }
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
                    if self.is_special(id) {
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
            n if FORMATTING.contains(&n) => {
                // naive adoption agency: close until the element is popped
                if self.in_scope(&[n]) {
                    self.generate_implied_end_tags(None);
                    self.pop_until(n);
                    if let Some(pos) = self.afe.iter().rposition(|e| {
                        !e.marker && self.doc.element_name(e.node) == Some(n)
                    }) {
                        self.afe.truncate(pos);
                    }
                }
            }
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
            _ => {
                for &id in self.stack.iter().rev() {
                    let en = self.doc.element_name(id).unwrap_or("");
                    if en == name {
                        self.generate_implied_end_tags(Some(name));
                        self.pop_until(name);
                        if let Some(pos) = self
                            .afe
                            .iter()
                            .rposition(|e| !e.marker && self.doc.element_name(e.node) == Some(name))
                        {
                            self.afe.truncate(pos);
                        }
                        return;
                    }
                    if self.is_special(id) {
                        return;
                    }
                }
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
                let c = self.doc.create_comment(&s);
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
