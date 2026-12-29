//! Tests for donnatella-css: tokenizer, parser, selectors, matching, cascade.

use donnatella_css::*;

fn doc(html: &str) -> donnatella_dom::Document {
    donnatella_html::parse(html)
}

// ---- tokenizer -------------------------------------------------------------

#[test]
fn tokenize_basics() {
    let toks = Tokenizer::tokenize("p.x > #a { color: rgb(1,2,3); margin: 0 auto }");
    assert!(toks.contains(&Token::Ident("p".into())));
    assert!(toks.contains(&Token::Hash("a".into())));
    assert!(toks.contains(&Token::Delim('>')));
    assert!(toks.contains(&Token::Function("rgb".into())));
    assert!(toks.contains(&Token::Number(0.0)));
    assert!(toks.contains(&Token::Ident("auto".into())));
    // Tokenizer::tokenize does not append a terminating Eof (documented);
    // the parser treats running out of tokens as EOF.
    assert!(matches!(toks.last(), Some(Token::Delim('}'))));
}

#[test]
fn tokenize_dimensions_and_strings() {
    let toks = Tokenizer::tokenize("a { width: 12.5px; content: \"hi \\22 there\"; background: url(x.png) }");
    assert!(toks.contains(&Token::Dimension(12.5, "px".into())));
    // \22 is an escaped quote; the whitespace after a hex escape is consumed
    assert!(toks.contains(&Token::Str("hi \"there".into())));
    assert!(toks.contains(&Token::Url("x.png".into())));
}

#[test]
fn tokenize_comments_are_dropped() {
    let toks = Tokenizer::tokenize("a /* comment */ b");
    let idents: Vec<_> = toks
        .iter()
        .filter_map(|t| match t {
            Token::Ident(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(idents, vec!["a", "b"]);
}

#[test]
fn tokenize_at_keyword_and_percentage() {
    let toks = Tokenizer::tokenize("@media screen { a { width: 50% } }");
    assert!(toks.contains(&Token::AtKeyword("media".into())));
    assert!(toks.contains(&Token::Percentage(50.0)));
}

// ---- parser -----------------------------------------------------------------

#[test]
fn parse_simple_stylesheet() {
    let sheet = parse_stylesheet("p { color: red; margin: 0 }\ndiv.x, span { padding: 1px 2px !important }");
    assert_eq!(sheet.rules.len(), 2);
    match &sheet.rules[0] {
        Rule::Qualified(q) => {
            assert_eq!(q.block.len(), 2);
            assert_eq!(q.block[0].name, "color");
            assert!(!q.block[0].important);
        }
        _ => panic!("expected qualified rule"),
    }
    match &sheet.rules[1] {
        Rule::Qualified(q) => {
            assert!(q.block[0].important);
            assert_eq!(tokens_to_string(&q.prelude), "div.x, span");
        }
        _ => panic!(),
    }
}

#[test]
fn parse_at_rules() {
    let sheet = parse_stylesheet(
        "@charset \"utf-8\"; @import url(x.css); @media screen and (max-width: 600px) { p { color: blue } }",
    );
    assert_eq!(sheet.rules.len(), 3);
    assert!(matches!(&sheet.rules[0], Rule::At(a) if a.name == "charset" && a.block == AtRuleBlock::None));
    assert!(matches!(&sheet.rules[1], Rule::At(a) if a.name == "import"));
    match &sheet.rules[2] {
        Rule::At(a) => {
            assert_eq!(a.name, "media");
            match &a.block {
                AtRuleBlock::Rules(rs) => assert_eq!(rs.len(), 1),
                _ => panic!("media should contain rules"),
            }
        }
        _ => panic!(),
    }
}

#[test]
fn parse_error_recovery() {
    // garbage between rules must not break parsing; the junk rule is kept
    // raw but carries an invalid selector, so the cascade will skip it
    let sheet = parse_stylesheet("p { color: red } ??? {{ }} div { color: green }");
    let valid: Vec<_> = sheet
        .rules
        .iter()
        .filter(|r| match r {
            Rule::Qualified(q) => parse_selector_list(&q.prelude).is_ok(),
            _ => false,
        })
        .collect();
    assert_eq!(valid.len(), 2);
}

#[test]
fn parse_declarations_for_style_attr() {
    let decls = parse_declarations("color: red; font-size: 12px !important; bogus");
    assert_eq!(decls.len(), 2);
    assert_eq!(decls[0].name, "color");
    assert!(!decls[0].important);
    assert!(decls[1].important);
}

// ---- selectors ---------------------------------------------------------------

#[test]
fn parse_selector_forms() {
    let sels = parse_selector_list(&Tokenizer::tokenize("div.a#b > p:first-child, ul li + li ~ span[x=y]")).unwrap();
    assert_eq!(sels.len(), 2);
    assert_eq!(sels[0].compounds.len(), 2);
    assert_eq!(sels[0].combinators, vec![Combinator::Child]);
    assert_eq!(sels[1].combinators.len(), 3);
    assert_eq!(
        sels[1].combinators,
        vec![
            Combinator::Descendant,
            Combinator::NextSibling,
            Combinator::LaterSibling
        ]
    );
}

#[test]
fn specificity_ordering() {
    let id = parse_selector_list(&Tokenizer::tokenize("#a")).unwrap()[0].specificity();
    let cls = parse_selector_list(&Tokenizer::tokenize(".b")).unwrap()[0].specificity();
    let typ = parse_selector_list(&Tokenizer::tokenize("p")).unwrap()[0].specificity();
    assert!(id > cls && cls > typ);
    assert_eq!(id, Specificity { a: 1, b: 0, c: 0 });
    assert_eq!(cls, Specificity { a: 0, b: 1, c: 0 });
    assert_eq!(typ, Specificity { a: 0, b: 0, c: 1 });
}

#[test]
fn an_plus_b_parsing() {
    assert_eq!(parse_an_plus_b("odd").unwrap(), AnPlusB { a: 2, b: 1 });
    assert_eq!(parse_an_plus_b("even").unwrap(), AnPlusB { a: 2, b: 0 });
    assert_eq!(parse_an_plus_b("3n+1").unwrap(), AnPlusB { a: 3, b: 1 });
    assert_eq!(parse_an_plus_b("-n+6").unwrap(), AnPlusB { a: -1, b: 6 });
    assert_eq!(parse_an_plus_b("5").unwrap(), AnPlusB { a: 0, b: 5 });
    assert!(AnPlusB { a: 2, b: 1 }.matches(3));
    assert!(!AnPlusB { a: 2, b: 1 }.matches(2));
    assert!(AnPlusB { a: -1, b: 6 }.matches(1));
    assert!(!AnPlusB { a: -1, b: 6 }.matches(7));
}

// ---- matching ------------------------------------------------------------------

#[test]
fn match_type_class_id() {
    let d = doc(r#"<div id="main" class="a b"><p class="a">x</p></div>"#);
    let div = d.get_element_by_id("main").unwrap();
    let p = d.get_elements_by_tag_name("p")[0];
    let state = PseudoState::default();
    let sel = |s: &str| parse_selector_list(&Tokenizer::tokenize(s)).unwrap();
    assert!(selector_matches(&d, div, &sel("#main"), &state));
    assert!(selector_matches(&d, div, &sel("div.a.b"), &state));
    assert!(!selector_matches(&d, div, &sel("span"), &state));
    assert!(selector_matches(&d, p, &sel("div > p.a"), &state));
    assert!(selector_matches(&d, p, &sel("div p"), &state));
    assert!(!selector_matches(&d, div, &sel("div p"), &state));
}

fn selector_matches(d: &donnatella_dom::Document, el: donnatella_dom::NodeId, sels: &[Selector], s: &PseudoState) -> bool {
    sels.iter().any(|sel| matches_selector(d, el, sel, s))
}

#[test]
fn default_matches_current_form_owners_and_authored_default_states() {
    let mut doc = doc(r#"
        <input id=external type=image form=f disabled>
        <form id=f><button id=internal>Submit</button></form>
        <button id=orphan type=submit>Unowned</button>
        <input id=checkbox type=checkbox checked>
        <input id=radio type=radio checked>
        <input id=text type=text checked>
        <select><option id=first>First</option><option id=second selected>Second</option></select>
    "#);
    let node = |doc: &donnatella_dom::Document, id| doc.get_element_by_id(id).unwrap();
    let selectors = parse_selector_list(&Tokenizer::tokenize(":default")).unwrap();
    let is_default = |doc: &donnatella_dom::Document, id| {
        selector_matches(doc, node(doc, id), &selectors, &PseudoState::default())
    };
    for id in ["external", "checkbox", "radio", "second"] {
        assert!(is_default(&doc, id), "{id}");
    }
    for id in ["internal", "orphan", "text", "first"] {
        assert!(!is_default(&doc, id), "{id}");
    }

    doc.set_input_checked(node(&doc, "checkbox"), false);
    doc.set_option_selected(node(&doc, "first"), true);
    assert!(is_default(&doc, "checkbox"));
    assert!(is_default(&doc, "second"));
    assert!(!is_default(&doc, "first"));

    doc.remove_attribute(node(&doc, "checkbox"), "checked");
    doc.set_attribute(node(&doc, "f"), "id", "new");
    assert!(!is_default(&doc, "checkbox"));
    assert!(!is_default(&doc, "external"));
    assert!(is_default(&doc, "internal"));
}

#[test]
fn match_attribute_selectors() {
    let d = doc(r#"<a href="https://example.com/x" lang="en-US">x</a><a>y</a>"#);
    let links = d.get_elements_by_tag_name("a");
    let state = PseudoState::default();
    let sel = |s: &str| parse_selector_list(&Tokenizer::tokenize(s)).unwrap();
    assert!(selector_matches(&d, links[0], &sel(r#"a[href^="https"]"#), &state));
    assert!(selector_matches(&d, links[0], &sel(r#"a[href$=".com/x"]"#), &state));
    assert!(selector_matches(&d, links[0], &sel(r#"a[lang|="en"]"#), &state));
    assert!(!selector_matches(&d, links[1], &sel(r#"a[href]"#), &state));
    assert!(selector_matches(&d, links[0], &sel(r#"a[href*="example"][href$="x"]"#), &state));
}

#[test]
fn active_label_matches_its_control_without_activating_the_controls_ancestors() {
    let mut doc = doc("<label id=label for=first><span id=hit>Choose</span></label>
                       <div id=wrapper><progress id=first></progress><input id=second></div>
                       <label id=implicit><span id=implicit_hit>Toggle</span><button id=third></button></label>");
    let node = |doc: &donnatella_dom::Document, id| doc.get_element_by_id(id).unwrap();
    let label = node(&doc, "label");
    let hit = node(&doc, "hit");
    let implicit_hit = node(&doc, "implicit_hit");
    let selectors = parse_selector_list(&Tokenizer::tokenize(":active")).unwrap();
    let active = |doc: &donnatella_dom::Document, id| {
        selector_matches(doc, node(doc, id), &selectors, &PseudoState::default())
    };

    doc.set_pointer_active(Some(hit));
    assert!(active(&doc, "label"));
    assert!(active(&doc, "first"));
    assert!(!active(&doc, "wrapper"));
    doc.set_attribute(label, "for", "second");
    assert!(!active(&doc, "first"));
    assert!(active(&doc, "second"));
    assert!(!active(&doc, "wrapper"));

    doc.set_pointer_active(None);
    assert!(!active(&doc, "label"));
    assert!(!active(&doc, "second"));
    doc.set_pointer_active(Some(implicit_hit));
    assert!(active(&doc, "implicit"));
    assert!(active(&doc, "third"));
    doc.set_pointer_active(None);
    assert!(!active(&doc, "third"));
}

#[test]
fn match_structural_pseudos() {
    let d = doc("<ul> \n<li>1</li><!-- gap --><li>2</li><li>3</li> \n</ul>\n<div>text<span></span><!-- gap --></div>");
    let lis = d.get_elements_by_tag_name("li");
    let state = PseudoState::default();
    let sel = |s: &str| parse_selector_list(&Tokenizer::tokenize(s)).unwrap();
    assert!(selector_matches(&d, lis[0], &sel("li:first-child"), &state));
    assert!(selector_matches(&d, lis[2], &sel("li:last-child"), &state));
    assert!(selector_matches(&d, lis[1], &sel("li:nth-child(2)"), &state));
    assert!(selector_matches(&d, lis[0], &sel("li:nth-child(odd)"), &state));
    assert!(selector_matches(&d, lis[2], &sel("li:nth-child(2n+1)"), &state));
    assert!(selector_matches(&d, lis[2], &sel("li:nth-last-child(1)"), &state));
    assert!(selector_matches(&d, lis[1], &sel("li:not(:first-child)"), &state));
    assert!(!selector_matches(&d, lis[0], &sel("li:not(:first-child)"), &state));
    assert!(!selector_matches(&d, lis[0], &sel("li:only-child"), &state));
    let singleton = d.get_elements_by_tag_name("span")[0];
    assert!(selector_matches(&d, singleton, &sel("span:only-child"), &state));
}

#[test]
fn match_sibling_combinators() {
    let d = doc("<div><h1>t</h1>text<!-- gap -->\n<p>a</p>\n<p>b</p><!-- gap --><span>s</span></div>");
    let ps = d.get_elements_by_tag_name("p");
    let span = d.get_elements_by_tag_name("span")[0];
    let state = PseudoState::default();
    let sel = |s: &str| parse_selector_list(&Tokenizer::tokenize(s)).unwrap();
    assert!(selector_matches(&d, ps[0], &sel("h1 + p"), &state));
    assert!(!selector_matches(&d, ps[1], &sel("h1 + p"), &state));
    assert!(selector_matches(&d, ps[1], &sel("p + p"), &state));
    assert!(selector_matches(&d, ps[1], &sel("h1 ~ p"), &state));
    assert!(selector_matches(&d, span, &sel("p ~ span"), &state));
}

#[test]
fn relational_selector_combinators_are_anchored_to_the_subject() {
    let d = doc(r#"
        <article><div id=subject>
          <section><span class=inside></span></section>
          <b class=child></b>
        </div>text<!-- comment --><aside><em class=near></em></aside><footer></footer></article>
    "#);
    let subject = d.get_element_by_id("subject").unwrap();
    let matches = |text| {
        let selectors = parse_selector_list(&Tokenizer::tokenize(text)).unwrap();
        selector_matches(&d, subject, &selectors, &PseudoState::default())
    };
    for selector in [
        ":has(.inside)", ":has(> section .inside)", ":has(> .child)", ":has(+ aside > .near)",
        ":has(~ footer)", ":has(+ aside + footer)", ":has(.missing, ~ footer)",
        ":has(:is(:has(*), .inside))", ":not(:has(+ footer))",
    ] {
        assert!(matches(selector), "{selector}");
    }
    for selector in [
        ":has(article .inside)", ":has(> .inside)", ":has(+ footer)", ":has(.near)",
        ":has(~ footer + aside)", ":has(:where(:has(*)))",
    ] {
        assert!(!matches(selector), "{selector}");
    }
}

#[test]
fn relational_selectors_use_maximum_specificity_and_reject_invalid_arguments() {
    let parse = |text| parse_selector_list(&Tokenizer::tokenize(text));
    let selector = parse("article:has(> #preferred, .result)").unwrap();
    assert_eq!(selector[0].specificity(), Specificity { a: 1, b: 0, c: 1 });
    let selector = parse(":has(.result, :where(#preferred))").unwrap();
    assert_eq!(selector[0].specificity(), Specificity { a: 0, b: 1, c: 0 });
    for invalid in [
        ":has()", ":has(>)", ":has(> + span)", ":has(div,)", ":has(div, 123)", ":has(:has(*))",
        ":has(:not(:has(*)))", ":has(::before)", ":has(:after)", ":has(:not(::before))",
    ] {
        assert!(parse(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn relational_selector_cascade_reflects_live_select_picker_state() {
    let mut d = doc("<div id=parent class=parent><select id=menu><option>One</option></select></div>");
    let parent = d.get_element_by_id("parent").unwrap();
    let menu = d.get_element_by_id("menu").unwrap();
    let css = ".parent:has(> select:open, > #other) { color: green } .parent { color: black }";
    assert_eq!(compute_styles(&d, css)[&parent].get("color"), Some("black"));
    assert!(d.show_select_picker(menu));
    assert_eq!(compute_styles(&d, css)[&parent].get("color"), Some("green"));
    assert_eq!(d.hide_select_picker(), Some(menu));
    assert_eq!(compute_styles(&d, css)[&parent].get("color"), Some("black"));
}

// ---- cascade ---------------------------------------------------------------------

#[test]
fn cascade_specificity_and_order() {
    let d = doc(r#"<p class="a" id="x">hi</p>"#);
    let p = d.get_elements_by_tag_name("p")[0];
    let styles = compute_styles(&d, "p { color: red } .a { color: green } #x { color: blue } p { color: black }");
    // id wins
    assert_eq!(styles[&p].get("color"), Some("blue"));
    // class beats type; later rule with same specificity wins
    let styles = compute_styles(&d, "p { color: red } p { color: black }");
    assert_eq!(styles[&p].get("color"), Some("black"));
}

#[test]
fn outline_shorthand_cascades_with_longhands_and_keeps_its_offset() {
    let d = doc("<div><p style='outline-style: inherit'></p></div>");
    let styles = compute_styles(&d, "
        div { outline: green thick solid; outline-offset: -2px; outline-width: 4px }
        p { outline: dashed blue; outline: hidden red; outline-offset: 10% }
    ");
    let div = &styles[&d.get_elements_by_tag_name("div")[0]];
    assert_eq!(div.get("outline-width"), Some("4px"));
    assert_eq!(div.get("outline-offset"), Some("-2px"));
    let p = &styles[&d.get_elements_by_tag_name("p")[0]];
    assert_eq!(p.get("outline-style"), Some("solid"));
    assert_eq!(p.get("outline-width"), Some("3px"));
    assert_eq!(p.get("outline-color"), Some("blue"));
    assert_eq!(p.get("outline-offset"), None);
}

#[test]
fn cascade_important_beats_inline() {
    let d = doc(r#"<p style="color: red">hi</p>"#);
    let p = d.get_elements_by_tag_name("p")[0];
    let styles = compute_styles(&d, "p { color: blue !important }");
    assert_eq!(styles[&p].get("color"), Some("blue"));
    // without !important, inline wins
    let styles = compute_styles(&d, "p { color: blue }");
    assert_eq!(styles[&p].get("color"), Some("red"));
}

#[test]
fn cascade_inheritance() {
    let d = doc(r#"<div style="color: green"><p><span>hi</span></p></div>"#);
    let styles = compute_styles(&d, "");
    let span = d.get_elements_by_tag_name("span")[0];
    assert_eq!(styles[&span].get("color"), Some("green"));
    // non-inherited property does not inherit
    let d = doc(r#"<div style="margin: 5px"><p>x</p></div>"#);
    let styles = compute_styles(&d, "");
    let p = d.get_elements_by_tag_name("p")[0];
    assert_eq!(styles[&p].get("margin"), None);
}

#[test]
fn cascade_media_rule_applies() {
    let d = doc("<p>x</p>");
    let p = d.get_elements_by_tag_name("p")[0];
    let styles = compute_styles(&d, "@media screen { p { color: teal } }");
    assert_eq!(styles[&p].get("color"), Some("teal"));
}

#[test]
fn style_engine_multiple_sheets() {
    let d = doc(r#"<p class="x">hi</p>"#);
    let p = d.get_elements_by_tag_name("p")[0];
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text("p { color: red; font-size: 10px }");
    engine.add_stylesheet_text(".x { color: blue }");
    let styles = engine.compute_all(&d);
    assert_eq!(styles[&p].get("color"), Some("blue"));
    assert_eq!(styles[&p].get("font-size"), Some("10px"));
}

#[test]
fn parser_survives_function_tokens_in_selectors() {
    // `:not([controls])` broke prelude depth tracking and killed the rest
    // of the stylesheet (this is what hid bootstrap from the engine)
    let css = "a{color:red} audio:not([controls]){display:none;height:0} b{color:blue}";
    let sheet = donnatella_css::parse_stylesheet(css);
    assert_eq!(sheet.rules.len(), 3);
    let d = donnatella_html::parse("<body><audio></audio><b>x</b></body>");
    let styles = donnatella_css::compute_styles(&d, css);
    let b = d.get_elements_by_tag_name("b")[0];
    assert_eq!(styles[&b].get("color"), Some("blue"));
}

#[test]
fn media_min_width_evaluated_against_viewport() {
    let css = "@media (min-width: 1200px) { .c { width: 1170px } } @media (max-width: 600px) { .c { width: 100px } } @media print { .c { width: 1px } } .c { color: red }";
    let d = donnatella_html::parse("<body><div class='c'>x</div></body>");
    let el = d.get_elements_by_tag_name("div")[0];
    let mut engine = donnatella_css::StyleEngine::new();
    engine.add_stylesheet_text(css);
    engine.set_viewport_width(2200.0);
    let s = engine.compute_all(&d);
    assert_eq!(s[&el].get("width"), Some("1170px"));
    assert_eq!(s[&el].get("color"), Some("red"), "print rule must not apply on screen");
    engine.set_viewport_width(500.0);
    let s = engine.compute_all(&d);
    assert_eq!(s[&el].get("width"), Some("100px"));
}

#[test]
fn pseudo_element_rules_do_not_pollute_originating_element() {
    let css = ".row:after { content: \" \"; clear: both; display: table } .row { color: red }";
    let d = donnatella_html::parse("<body><div class='row'>x</div></body>");
    let row = d.get_elements_by_tag_name("div")[0];
    let mut engine = donnatella_css::StyleEngine::new();
    engine.add_stylesheet_text(css);
    let (els, pseudo) = engine.compute_all_pseudo(&d);
    assert_eq!(els[&row].get("content"), None, "element must not get :after declarations");
    assert_eq!(els[&row].get("color"), Some("red"));
    let after = pseudo
        .iter()
        .find(|((el, pe), _)| *el == row && *pe == donnatella_css::PseudoElement::After);
    let (_, cs) = after.expect(":after style");
    assert_eq!(cs.get("clear"), Some("both"));
    assert!(cs.get("content").is_some());
}

#[test]
fn single_colon_pseudo_elements_parse() {
    let sels = donnatella_css::parse_selector_list(&donnatella_css::Tokenizer::tokenize(".row:before, .row:after, p")).unwrap();
    assert_eq!(sels.len(), 3);
    assert!(sels[0].pseudo_element().is_some());
    assert!(sels[1].pseudo_element().is_some());
    assert!(sels[2].pseudo_element().is_none());
}

#[test]
fn expand_imports_replaces_with_fetched_text() {
    let loader = |u: &str| -> Option<String> {
        match u {
            "https://x.test/a.css" => Some("a { color: red }".to_string()),
            "https://x.test/b.css" => Some("@import url(\"c.css\"); b { color: blue }".to_string()),
            "https://x.test/c.css" => Some("c { color: green }".to_string()),
            _ => None,
        }
    };
    let resolve = |base: &str, u: &str| -> String {
        if u.starts_with("http") {
            u.to_string()
        } else {
            let dir = base.rsplit_once('/').map(|(d, _)| d).unwrap_or(base);
            format!("{}/{}", dir, u)
        }
    };
    let css = "@import url(\"a.css\"); @import url(b.css); p { margin: 0 }";
    let out = donnatella_css::expand_imports(css, "https://x.test/", &resolve, &loader);
    assert!(out.contains("a { color: red;"), "{}", out);
    assert!(out.contains("b { color: blue;"), "{}", out);
    assert!(out.contains("c { color: green;"), "nested import: {}", out);
    assert!(out.contains("p { margin: 0;"));
    assert!(!out.contains("@import"), "imports replaced: {}", out);
}

#[test]
fn expand_imports_resolves_against_importing_sheet_url() {
    // essence.css lives in /css/ and imports "menu.css": must resolve to
    // /css/menu.css, not /menu.css (the page-URL bug that dropped home.css)
    let loader = |u: &str| -> Option<String> {
        match u {
            "https://site.test/css/essence.css" => {
                Some("@import url(\"menu.css\"); body { margin: 0 }".to_string())
            }
            "https://site.test/css/menu.css" => Some("nav { color: red }".to_string()),
            _ => None,
        }
    };
    let resolve = |base: &str, u: &str| -> String {
        if u.starts_with("http") {
            u.to_string()
        } else {
            let dir = base.rsplit_once('/').map(|(d, _)| d).unwrap_or(base);
            format!("{}/{}", dir, u)
        }
    };
    let css = "@import url(\"css/essence.css\");";
    let out = donnatella_css::expand_imports(css, "https://site.test/", &resolve, &loader);
    assert!(out.contains("nav { color: red;"), "nested import via sheet dir: {}", out);
    assert!(out.contains("body { margin: 0;"), "{}", out);
}

#[test]
fn collect_font_faces_parses_rules() {
    let css = r#"
        @font-face {
            font-family: 'Macondo';
            src: url(https://fonts.gstatic.com/s/macondo/v27/x.ttf) format('truetype');
        }
        @media screen {
            @font-face {
                font-family: "Slabo 27px";
                src: url(/fonts/slabo.woff) format('woff'), url(/fonts/slabo.ttf) format('truetype');
                font-weight: 700;
                font-style: italic;
            }
        }
        p { font-family: "Slabo 27px", serif }
    "#;
    let faces = donnatella_css::collect_font_faces(css);
    assert_eq!(faces.len(), 2, "{:?}", faces);
    assert_eq!(faces[0].family, "Macondo");
    assert_eq!(faces[0].srcs, vec!["https://fonts.gstatic.com/s/macondo/v27/x.ttf".to_string()]);
    assert_eq!(faces[0].weight, 400);
    assert!(!faces[0].italic);
    assert_eq!(faces[1].family, "Slabo 27px");
    assert_eq!(faces[1].srcs.len(), 2);
    assert_eq!(faces[1].weight, 700);
    assert!(faces[1].italic);
}

#[test]
fn font_family_keeps_full_list() {
    let doc = donnatella_html::parse("<body><p>x</p></body>");
    let mut engine = donnatella_css::StyleEngine::new();
    engine.add_stylesheet_text("p { font-family: \"Slabo 27px\", Oxygen, sans-serif; font-size: 20px }");
    let styles = engine.compute_all(&doc);
    let p = doc.get_elements_by_tag_name("p")[0];
    let cs = &styles[&p];
    let font = donnatella_css::font_from_props(&|k| cs.get(k));
    assert_eq!(font.family, "Slabo 27px, Oxygen, sans-serif");
    assert_eq!(font.size_px, 20.0);
}


#[test]
fn media_types_not_only_and() {
    let d = doc("<body><p id=\"a\">x</p></body>");
    let el = d.get_elements_by_tag_name("p")[0];
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(
        "@media screen { #a { color: red } }
         @media print { #a { color: blue } }
         @media not screen { #a { background-color: green } }
         @media only screen and (min-width: 100px) { #a { text-align: center } }
         @media screen and (orientation: landscape) { #a { float: right } }
         @media (min-height: 500px) { #a { clear: both } }",
    );
    engine.set_viewport_width(800.0);
    engine.set_viewport_height(600.0);
    let s = engine.compute_all(&d);
    let p = &s[&el];
    assert_eq!(p.get("color"), Some("red"), "screen matches, print does not");
    assert_eq!(p.get("background-color"), None, "not screen is false on screen");
    assert_eq!(p.get("text-align"), Some("center"), "only screen and (min-width:100) at 800");
    assert_eq!(p.get("float"), Some("right"), "orientation landscape (800x600)");
    assert_eq!(p.get("clear"), Some("both"), "min-height 500 <= 600");
    // portrait + min-width fails: orientation and only-screen rules drop out
    engine.set_viewport_width(400.0);
    engine.set_viewport_height(900.0);
    let s = engine.compute_all(&d);
    let p = &s[&el];
    assert_eq!(p.get("float"), None, "portrait: orientation landscape false");
    assert_eq!(p.get("text-align"), Some("center"), "400 >= 100 so only-rule still applies");
    assert_eq!(p.get("clear"), Some("both"), "900 >= 500");
    engine.set_viewport_width(50.0);
    let s = engine.compute_all(&d);
    assert_eq!(s[&el].get("text-align"), None, "50 < 100: only-rule drops out");
}

#[test]
fn media_not_negates_feature_query() {
    let d = doc("<body><p id=\"a\">x</p></body>");
    let el = d.get_elements_by_tag_name("p")[0];
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text("@media not (max-width: 500px) { #a { color: red } }");
    engine.set_viewport_width(800.0);
    let s = engine.compute_all(&d);
    assert_eq!(s[&el].get("color"), Some("red"), "800 > 500 so not(max-width:500) matches");
    engine.set_viewport_width(400.0);
    let s = engine.compute_all(&d);
    assert_eq!(s[&el].get("color"), None);
}

#[test]
fn html_list_type_uses_element_specific_presentational_hints() {
    let mut doc = donnatella_html::parse(r#"
        <ol id="upper" type="A"><li id="lower" type="a"><li id="roman" type="I">
          <li id="bullet" type="SqUaRe"><li id="override" type="1"></ol>
        <ol id="invalid-ordered" type="circle"><li>Ordered</ol>
        <ul id="circle" type="CiRcLe"><li id="disc" type="DiSc"><li id="invalid" type="diſc"></ul>
        <ul id="invalid-unordered" type="I"><li>Unordered</ul>
        <dir id="no-hint" type="square"><li>Directory</dir>
    "#);
    let mut engine = donnatella_css::StyleEngine::new();
    engine.set_user_agent_stylesheet_text("ol { list-style-type: decimal } ul, dir { list-style-type: disc }");
    engine.add_stylesheet_text(":where(#override) { list-style-type: none }");
    let expected = [
        ("upper", "upper-alpha"), ("lower", "lower-alpha"), ("roman", "upper-roman"),
        ("bullet", "square"), ("override", "none"), ("invalid-ordered", "decimal"),
        ("circle", "circle"), ("disc", "disc"), ("invalid", "circle"),
        ("invalid-unordered", "disc"), ("no-hint", "disc"),
    ];
    for is_xml in [false, true] {
        doc.is_xml = is_xml;
        let styles = engine.compute_all(&doc);
        for (id, marker) in expected {
            let node = doc.get_element_by_id(id).unwrap();
            assert_eq!(styles[&node].get("list-style-type"), Some(marker), "{id}, XML={is_xml}");
        }
    }
}

#[test]
fn list_style_shorthand_participates_in_longhand_cascade() {
    let doc = donnatella_html::parse(
        "<ol><li id=reset>X</li><li id=priority style='list-style: none outside'>Y</li>         <li id=invalid>Z</li><li id=wide style='list-style: revert'>W</li></ol>",
    );
    let mut engine = donnatella_css::StyleEngine::new();
    engine.set_user_agent_stylesheet_text("#wide { list-style: square outside }");
    engine.add_stylesheet_text(
        r#"ol { list-style: circle inside url(marker.png) }
        #reset { list-style: '"X"\\ ' outside }
        #priority { list-style-type: upper-roman !important }
        #invalid { list-style: outside; list-style: square circle; list-style-type: symbols(numeric "a") }
        #wide { list-style: lower-greek inside }"#,
    );
    let styles = engine.compute_all(&doc);
    let items = doc.get_elements_by_tag_name("li");
    let reset = &styles[&items[0]];
    assert_eq!(reset.get("list-style-position"), Some("outside"));
    assert_eq!(reset.get("list-style-image"), Some("none"));
    assert_eq!(
        donnatella_css::Tokenizer::tokenize(reset.get("list-style-type").unwrap()),
        [donnatella_css::Token::Str("\"X\"\\ ".into())],
    );
    let priority = &styles[&items[1]];
    assert_eq!(priority.get("list-style-type"), Some("upper-roman"));
    assert_eq!(priority.get("list-style-position"), Some("outside"));
    assert_eq!(priority.get("list-style-image"), Some("none"));
    let invalid = &styles[&items[2]];
    assert_eq!(invalid.get("list-style-type"), Some("disc"));
    assert_eq!(invalid.get("list-style-image"), Some("none"));
    let wide = &styles[&items[3]];
    assert_eq!(wide.get("list-style-type"), Some("square"));
    assert_eq!(wide.get("list-style-position"), Some("outside"));
}

#[test]
fn list_style_image_uses_the_declaring_sheet_url() {
    let resolve = |base: &str, path: &str| {
        format!("{}/{}", base.rsplit_once('/').unwrap().0, path)
    };
    let load = |url: &str| {
        assert_eq!(url, "https://example.test/styles/list.css");
        Some(r#"@media screen { li { list-style: none url("marker one.png") inside } }"#.into())
    };
    let css = donnatella_css::expand_imports(
        "@import 'styles/list.css';",
        "https://example.test/index.html",
        &resolve,
        &load,
    );
    let doc = donnatella_html::parse("<ul><li>X</li></ul>");
    let styles = donnatella_css::compute_styles(&doc, &css);
    let li = doc.get_elements_by_tag_name("li")[0];
    assert_eq!(styles[&li].get("list-style-type"), Some("none"));
    assert_eq!(styles[&li].get("list-style-position"), Some("inside"));
    assert_eq!(
        donnatella_css::Tokenizer::tokenize(styles[&li].get("list-style-image").unwrap()),
        [donnatella_css::Token::Url("https://example.test/styles/marker one.png".into())],
    );
}

#[test]
fn invalid_counter_values_do_not_enter_the_cascade() {
    let doc = donnatella_html::parse(
        "<p id=item style='counter-set: chapter 4; counter-set: reversed(chapter) !important'>text",
    );
    let css = r#"
        p {
            counter-reset: reversed(chapter) 6;
            counter-increment: chapter -2;
        }
        #item {
            counter-reset: reversed(none) !important;
            counter-increment: chapter 1.5 !important;
        }"#;
    let styles = donnatella_css::compute_styles(&doc, css);
    let computed = &styles[&doc.get_element_by_id("item").unwrap()];
    let reset = donnatella_css::Tokenizer::tokenize(computed.get("counter-reset").unwrap());
    use donnatella_css::counters::{parse_counter_values, CounterProperty};
    let reset = parse_counter_values(&reset, CounterProperty::Reset).unwrap();
    assert_eq!(reset.len(), 1);
    assert_eq!(reset[0].name, "chapter");
    assert!(reset[0].reversed);
    assert_eq!(reset[0].integer, Some(6));
    for (property, name, expected) in [
        (CounterProperty::Increment, "counter-increment", -2),
        (CounterProperty::Set, "counter-set", 4),
    ] {
        let tokens = donnatella_css::Tokenizer::tokenize(computed.get(name).unwrap());
        let values = parse_counter_values(&tokens, property).unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!(values[0].name, "chapter");
        assert_eq!(values[0].integer, Some(expected));
    }
}

#[test]
fn physical_border_shorthands_compete_in_the_longhand_cascade() {
    let doc = donnatella_html::parse(
        "<p id=early></p><p id=late></p><p id=inline style='border: thin solid lime'></p>",
    );
    let styles = compute_styles(
        &doc,
        r#"
        #early { border-top: 2px solid red; border: 4px dotted blue }
        #late { border: 4px dotted blue; border-left-width: thick; border-width: 1px 2px 3px }
        #late { border-right: double; border-top-color: green }
        #inline { border-bottom: thick dashed red !important; border-right-color: blue }
        "#,
    );
    let get = |id| &styles[&doc.get_element_by_id(id).unwrap()];
    let early = get("early");
    assert_eq!(early.get("border-top-width"), Some("4px"));
    assert_eq!(early.get("border-top-style"), Some("dotted"));
    assert_eq!(early.get("border-top-color"), Some("blue"));

    let late = get("late");
    assert_eq!(late.get("border-left-width"), Some("2px"));
    assert_eq!(late.get("border-bottom-width"), Some("3px"));
    assert_eq!(late.get("border-right-width"), Some("3px"));
    assert_eq!(late.get("border-right-style"), Some("double"));
    assert_eq!(late.get("border-right-color"), Some("currentcolor"));
    assert_eq!(late.get("border-top-color"), Some("green"));

    let inline = get("inline");
    assert_eq!(inline.get("border-bottom-width"), Some("5px"));
    assert_eq!(inline.get("border-bottom-style"), Some("dashed"));
    assert_eq!(inline.get("border-bottom-color"), Some("red"));
    assert_eq!(inline.get("border-right-color"), Some("lime"));
    assert_eq!(inline.get("border-left-width"), Some("1px"));
}

#[test]
fn logical_borders_cascade_with_physical_sides_in_the_element_axes() {
    let doc = donnatella_html::parse("<div><p id=target></p></div>");
    let mut engine = donnatella_css::StyleEngine::new();
    engine.set_user_agent_stylesheet_text("#target { border-inline-start-color: red }");
    engine.add_stylesheet_text(
        "div { writing-mode: vertical-rl; direction: rtl }
         p { --stroke: 4px solid aqua;
             border-block: var(--stroke);
             border-right-width: 6px;
             border-inline-width: thin thick;
             border-bottom-width: var(--missing, medium);
             border-inline-style: solid dotted;
             border-bottom-color: green;
             border-inline-end-color: blue !important;
             border-top-color: orange }",
    );
    let styles = engine.compute_all(&doc);
    let style = &styles[&doc.get_element_by_id("target").unwrap()];
    for (side, width, line, color) in [
        ("right", "6px", "solid", "aqua"),
        ("left", "4px", "solid", "aqua"),
        ("bottom", "3px", "solid", "green"),
        ("top", "5px", "dotted", "blue"),
    ] {
        assert_eq!(style.get(&format!("border-{side}-width")), Some(width));
        assert_eq!(style.get(&format!("border-{side}-style")), Some(line));
        assert_eq!(style.get(&format!("border-{side}-color")), Some(color));
    }
    assert_eq!(style.get("border-block-start-width"), Some("6px"));
}

#[test]
fn border_shorthand_parses_color_functions_and_ignores_invalid_declarations() {
    let doc = donnatella_html::parse("<p id=border></p>");
    let styles = compute_styles(
        &doc,
        r#"p {
            border-left: rgba(20, 40, 60, 0.5) currentColor dashed;
            border-left: RGB(20, 40, 60) DOUBLE 2px;
            border-left: -3px solid red !important;
            border-left: 10% solid red !important;
            border-left: dashed dotted cyan !important;
            border-left: solid bogus !important;
            border-left: inherit solid !important;
            border-left-width: auto !important;
            border-left-color: red blue !important;
            border-width: 1px invalid 2px !important;
            border-top: transparent;
        }"#,
    );
    let border = &styles[&doc.get_element_by_id("border").unwrap()];
    assert_eq!(border.get("border-left-width"), Some("2px"));
    assert_eq!(border.get("border-left-style"), Some("double"));
    assert_eq!(
        donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize(
            border.get("border-left-color").unwrap(),
        )),
        Some(donnatella_css::Color { r: 20, g: 40, b: 60, a: 1.0 }),
    );
    assert_eq!(border.get("border-top-width"), Some("3px"));
    assert_eq!(border.get("border-top-style"), Some("none"));
    assert_eq!(border.get("border-top-color"), Some("transparent"));
    assert_eq!(border.get("border-bottom-style"), None);
}

#[test]
fn border_shorthand_css_wide_keywords_apply_to_every_component() {
    let doc = donnatella_html::parse("<div><p id=border></p></div>");
    let mut engine = donnatella_css::StyleEngine::new();
    engine.set_user_agent_stylesheet_text("#border { border-bottom: thin dotted gray }");
    engine.add_stylesheet_text(
        r#"div { border-top: thin dashed red }
           p { border: 5px solid blue; border-top: inherit;
               border-right: unset; border-left: initial; border-bottom: revert }"#,
    );
    let styles = engine.compute_all(&doc);
    let border = &styles[&doc.get_element_by_id("border").unwrap()];
    assert_eq!(border.get("border-top-width"), Some("1px"));
    assert_eq!(border.get("border-top-style"), Some("dashed"));
    assert_eq!(border.get("border-top-color"), Some("red"));
    for edge in ["right", "left"] {
        assert_eq!(border.get(&format!("border-{edge}-width")), Some("3px"));
        assert_eq!(border.get(&format!("border-{edge}-style")), Some("none"));
        assert_eq!(border.get(&format!("border-{edge}-color")), Some("currentcolor"));
    }
    assert_eq!(border.get("border-bottom-width"), Some("1px"));
    assert_eq!(border.get("border-bottom-style"), Some("dotted"));
    assert_eq!(border.get("border-bottom-color"), Some("gray"));
}

/// Computed font size of the element with id `t`, and its font family.
fn computed_font(css: &str, body: &str) -> (f64, String) {
    let d = doc(body);
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(css);
    let styles = engine.compute_all(&d);
    let cs = &styles[&d.get_element_by_id("t").unwrap()];
    let font = donnatella_css::font_from_props(&|name| cs.get(name));
    (font.size_px, font.family)
}

#[test]
fn relative_font_sizes_resolve_once_against_the_parent() {
    let body = "<body><div><section><p id=t>x</p></section></div></body>";
    for (css, expected) in [
        ("body { font-size: 100% }", 16.0),
        ("div { font-size: 50% }", 8.0),
        ("div { font-size: 2em }", 32.0),
        ("body { font-size: 20px } div { font-size: 150% }", 30.0),
        ("div { font-size: 150% } p { font-size: 50% }", 12.0),
        ("html { font-size: 10px } div { font-size: 40px } p { font-size: 2rem }", 20.0),
        ("div { font-size: 20px } p { font-size: larger }", 24.0),
        ("div { font-size: 20px } p { font-size: inherit }", 20.0),
        ("div { font-size: 20px } p { font-size: initial }", 16.0),
    ] {
        assert_eq!(computed_font(css, body).0, expected, "{css}");
    }
}

fn computed_line_height(css: &str, body: &str) -> String {
    let d = doc(body);
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(css);
    let styles = engine.compute_all(&d);
    let cs = &styles[&d.get_element_by_id("t").unwrap()];
    cs.get("line-height").unwrap_or("normal").to_string()
}

#[test]
fn line_height_computes_lengths_before_inheritance() {
    let body = "<body><div><p id=t>x</p></div></body>";
    for (css, expected) in [
        ("div { font-size: 20px; line-height: 2em } p { font-size: 10px }", "40px"),
        ("div { font-size: 20px; line-height: 150% } p { font-size: 10px }", "30px"),
        ("div { font-size: 20px; line-height: 2 } p { font-size: 10px }", "2"),
        ("p { font-size: 20px; line-height: 150% }", "30px"),
        ("div { font-size: 20px; line-height: 2em } p { font-size: 10px; line-height: 150% }", "15px"),
        ("div { line-height: normal }", "normal"),
    ] {
        assert_eq!(computed_line_height(css, body), expected, "{css}");
    }
}

#[test]
fn font_shorthand_cascades_and_inherits() {
    let body = "<body><div><p id=t>x</p></div></body>";
    for (css, size, family) in [
        ("body { font: 100% Oxygen, sans-serif }", 16.0, "Oxygen, sans-serif"),
        ("body { font: 90%/1.5 Oxygen }", 14.4, "Oxygen"),
        ("body { font: 25px/1 Ahem }", 25.0, "Ahem"),
        ("body { font: 1.25em \"Segoe UI\", serif }", 20.0, "Segoe UI, serif"),
        ("body { font: bold 20px / 2 Oxygen }", 20.0, "Oxygen"),
        ("body { font-size: 30px } p { font: 50% Oxygen }", 15.0, "Oxygen"),
        ("p { font: 12px Oxygen } p { font-size: 18px }", 18.0, "Oxygen"),
        ("p { font-size: 18px } p { font: 12px Oxygen }", 12.0, "Oxygen"),
    ] {
        assert_eq!(computed_font(css, body), (size, family.to_string()), "{css}");
    }
}

#[test]
fn font_shorthand_cascades_line_height() {
    let body = "<body><div><p id=t>x</p></div></body>";
    for (css, expected) in [
        ("div { font: 16px/0 monospace }", "0"),
        ("div { font: 20px/150% serif } p { font-size: 10px }", "30px"),
        ("div { font: 20px/1.5 serif } p { font-size: 10px }", "1.5"),
        ("div { font: 20px/2em serif } p { font: inherit }", "40px"),
        ("div { font: 20px/0 serif } p { font: unset }", "0"),
        ("div { font: 20px/0 serif } p { font: initial }", "normal"),
        ("div { font: 20px/0 serif } p { font: 10px/2 serif; font: revert }", "0"),
        ("div { line-height: 2 } p { font: 10px serif }", "normal"),
        ("p { line-height: 2; font: 10px serif }", "normal"),
        ("p { font: 10px/0 serif; line-height: 2 }", "2"),
        ("p { font: 10px/0 serif !important; line-height: 2 }", "0"),
        ("p { line-height: 2; font: 10px/-1 serif }", "2"),
        ("p { line-height: 2; font: 10px/0 }", "2"),
    ] {
        assert_eq!(computed_line_height(css, body), expected, "{css}");
    }
}

#[test]
fn font_family_text_cannot_add_declarations() {
    let d = doc("<body><p>x</p></body>");
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(r#"p { font: 12px "a; display: none" }"#);
    let styles = engine.compute_all(&d);
    let cs = &styles[&d.get_elements_by_tag_name("p")[0]];
    assert_eq!(cs.get("display"), None);
    let font = donnatella_css::font_from_props(&|name| cs.get(name));
    assert_eq!(font.family, "a; display: none");
}

#[test]
fn html_first_strong_directionality_handles_isolates_boundaries_and_mutations() {
    use donnatella_dom::Directionality::{Ltr, Rtl};
    let mut doc = doc(r#"<body dir=rtl>
        <span id=inherited>abc</span><bdi id=neutral>123 !</bdi>
        <bdi id=he> 123 אבג</bdi><bdi id=invalid dir=foo>abc</bdi>
        <div id=auto dir=auto><bdi>English</bdi><span dir=ltr>skip</span><script>skip</script> 123 العربية</div>
        <div id=adlam dir=auto>123 𞤀</div><div id=empty dir=auto>123 !</div>
        <input id=input dir=auto value='123 אב'><input id=telephone type=tel>
        <textarea id=textarea dir=auto>אב</textarea><input id=number dir=auto type=number value='אב'>
        <input id=unknown dir=auto type=unknown value='אב'>
        <div id=nestedinvalid dir=auto><span dir=invalid>אב</span>English</div>
        <div id=author dir=rtl style='direction:ltr'>abc</div>
    </body>"#);
    let direction = |id: &str| doc.directionality(doc.get_element_by_id(id).unwrap());
    for (id, expected) in [("inherited", Rtl), ("neutral", Ltr), ("he", Rtl), ("invalid", Ltr), ("auto", Rtl), ("adlam", Rtl), ("empty", Ltr), ("input", Rtl), ("telephone", Ltr), ("textarea", Rtl), ("number", Ltr), ("unknown", Rtl), ("nestedinvalid", Rtl), ("author", Rtl)] {
        assert_eq!(direction(id), expected, "{id}");
    }
    let styles = compute_styles(&doc, ":dir(rtl) { color:red } :dir(ltr) { color:blue }");
    let style = |id: &str, name: &str| styles.get(&doc.get_element_by_id(id).unwrap()).unwrap().get(name).unwrap().to_string();
    assert_eq!(style("he", "direction"), "rtl");
    assert_eq!(style("neutral", "direction"), "ltr");
    assert_eq!(style("inherited", "direction"), "rtl");
    assert_eq!(style("author", "direction"), "ltr");
    assert_eq!(style("author", "color"), "red");
    assert_eq!(style("neutral", "color"), "blue");
    let he = doc.get_element_by_id("he").unwrap();
    doc.set_text_content(he, "123 hello");
    assert_eq!(doc.directionality(he), Ltr);
    let styles = compute_styles(&doc, ":dir(ltr) { color:blue }");
    assert_eq!(styles[&he].get("direction"), Some("ltr"));
    assert_eq!(styles[&he].get("color"), Some("blue"));
}

#[test]
fn dir_selector_rejects_invalid_arguments() {
    let doc = doc("<p id=x>text</p>");
    let id = doc.get_element_by_id("x").unwrap();
    let styles = compute_styles(&doc, "p:dir(auto) { color:red } p:dir(rtl,ltr) { color:red }");
    assert_ne!(styles[&id].get("color"), Some("red"));
}

// ---- custom properties / var() ----------------------------------------------------

/// Collapse whitespace runs and drop spaces before ')' so assertions do not
/// depend on the tokenizer's exact spacing.
fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").replace(" )", ")")
}

#[test]
fn var_substitutes_custom_property() {
    let d = doc(r#"<p id="x">hi</p>"#);
    let p = d.get_element_by_id("x").unwrap();
    let styles = compute_styles(&d, ":root { --main-color: #ff0000 } p { color: var(--main-color) }");
    assert_eq!(styles[&p].get("color"), Some("#ff0000"));
}

#[test]
fn var_fallback_used_when_property_undefined() {
    let d = doc(r#"<p id="x">hi</p>"#);
    let p = d.get_element_by_id("x").unwrap();
    let styles = compute_styles(&d, "p { color: var(--undefined, blue) }");
    assert_eq!(styles[&p].get("color"), Some("blue"));
    // nested parens inside the fallback
    let styles = compute_styles(&d, "p { color: var(--undefined, rgba(0, 0, 0, .8)) }");
    assert_eq!(norm(styles[&p].get("color").unwrap()), "rgba(0, 0, 0, 0.8)");
}

#[test]
fn var_unresolvable_drops_or_inherits_the_declaration() {
    let d = doc(r#"<div style="color: green"><p id="x">hi</p></div>"#);
    let p = d.get_element_by_id("x").unwrap();
    // color is inherited: invalid var() falls back to the inherited value
    let styles = compute_styles(&d, "p { color: var(--undefined) }");
    assert_eq!(styles[&p].get("color"), Some("green"));
    // border-color is not inherited: the declaration is dropped
    let styles = compute_styles(&d, "p { border-color: var(--undefined) }");
    assert_eq!(styles[&p].get("border-color"), None);
}

#[test]
fn custom_properties_inherit_and_reference_each_other() {
    let d = doc(r#"<div id="a"><p id="b">hi</p></div>"#);
    let b = d.get_element_by_id("b").unwrap();
    let styles = compute_styles(
        &d,
        "#a { --one: 10px; --two: calc(var(--one) * 2) } #b { width: var(--two) }",
    );
    assert_eq!(norm(styles[&b].get("width").unwrap()), "calc(10px * 2)");
    assert_eq!(styles[&b].get("--one"), Some("10px"));
}

#[test]
fn elements_share_custom_properties_until_they_change_one() {
    let d = doc(r#"<div id="a"><p id="b"></p><p id="c"></p><p id="d"></p></div>"#);
    let styles = compute_styles(
        &d,
        "* { --all: 0 } #a { --one: 1; --Case: x; -webkit-x: y } #c { --one: 2 } #d { --one: var(--missing) }
         #a::before { content: var(--one); --one: 3 }",
    );
    let style = |id: &str| &styles[&d.get_element_by_id(id).unwrap()];
    assert!(std::sync::Arc::ptr_eq(&style("a").custom, &style("b").custom));
    assert_eq!(style("c").get("--one"), Some("2"));
    assert_eq!((style("c").get("--Case"), style("c").get("--case")), (Some("x"), None));
    // invalid rather than inherited
    assert_eq!((style("d").get("--one"), style("d").get("--all")), (None, Some("0")));
    assert_eq!(style("a").props.get("-webkit-x").map(String::as_str), Some("y"));
    assert!(style("a").props.keys().all(|name| !name.starts_with("--")));
}

#[test]
fn custom_property_cycles_are_invalid() {
    let d = doc(r#"<p id="x">hi</p>"#);
    let p = d.get_element_by_id("x").unwrap();
    let styles = compute_styles(&d, "p { --a: var(--b); --b: var(--a); color: var(--a, red) }");
    // the cycle makes --a unresolvable, so the fallback applies
    assert_eq!(styles[&p].get("color"), Some("red"));
}

#[test]
fn custom_property_names_are_case_sensitive() {
    let d = doc(r#"<p id="x">hi</p>"#);
    let p = d.get_element_by_id("x").unwrap();
    let styles = compute_styles(&d, "p { --Foo: red; --foo: blue; color: var(--Foo); border-color: var(--foo) }");
    assert_eq!(styles[&p].get("color"), Some("red"));
    assert_eq!(styles[&p].get("border-color"), Some("blue"));
}

#[test]
fn var_works_in_shorthand_and_inline_style() {
    let d = doc(r#"<p id="x" style="margin: var(--m)">hi</p>"#);
    let p = d.get_element_by_id("x").unwrap();
    let styles = compute_styles(&d, ":root { --m: 8px }");
    assert_eq!(styles[&p].get("margin"), Some("8px"));
}

#[test]
fn logical_box_properties_follow_axes_and_cascade_with_physical_properties() {
    let doc = donnatella_html::parse(
        r#"<div id="parent"><div id="rtl"></div><div id="vertical"></div></div>"#,
    );
    let styles = compute_styles(&doc, r#"
        #parent {
            width: 50px;
            inline-size: 100px;
            block-size: 60px;
            margin-inline: 13px 17px;
            padding-inline: 3px 7px;
        }
        #rtl {
            --dir: rtl;
            direction: var(--dir);
            width: 40px !important;
            inline-size: 99px;
            margin-inline-start: inherit;
            margin-left: 2px;
            padding: 9px;
            padding-inline-start: inherit;
        }
        #vertical {
            writing-mode: vertical-rl;
            max-block-size: 80px;
            min-inline-size: 90px;
            --sides: 19px 23px;
            margin-inline: var(--sides);
            margin-inline-end: 29px;
            margin-block: 5px 7px;
            padding: 2px;
            padding-inline: var(--sides);
            padding-bottom: 31px;
        }
    "#);
    let value = |id: &str, property: &str| styles[&doc.get_element_by_id(id).unwrap()].get(property);
    assert_eq!(value("parent", "width"), Some("100px"));
    assert_eq!(value("parent", "height"), Some("60px"));
    assert_eq!(value("rtl", "inline-size"), Some("40px"));
    assert_eq!(value("rtl", "margin-right"), Some("13px"));
    assert_eq!(value("rtl", "margin-inline-end"), Some("2px"));
    assert_eq!(value("vertical", "max-width"), Some("80px"));
    assert_eq!(value("vertical", "min-height"), Some("90px"));
    assert_eq!(value("vertical", "margin-top"), Some("19px"));
    assert_eq!(value("vertical", "margin-bottom"), Some("29px"));
    assert_eq!(value("vertical", "margin-right"), Some("5px"));
    assert_eq!(value("vertical", "margin-left"), Some("7px"));
    assert_eq!(value("rtl", "padding-right"), Some("3px"));
    assert_eq!(value("rtl", "padding-inline-end"), Some("9px"));
    assert_eq!(value("vertical", "padding-top"), Some("19px"));
    assert_eq!(value("vertical", "padding-inline-end"), Some("31px"));
    assert_eq!(value("vertical", "padding-block-start"), Some("2px"));
}

#[test]
fn physical_insets_accept_unitless_lengths_only_in_full_quirks_mode() {
    let mut engine = donnatella_css::StyleEngine::new();
    engine.add_stylesheet_text("
        #target {
            inset: 4px;
            inset: 99;
            inset-block-start: 99;
            inset-inline: 99;
            top: 12;
            bottom: var(--bottom);
        }
        #target::before { left: 11; }
    ");
    for (doctype, top, bottom, left, pseudo_left) in [
        ("", "12px", "9px", "18px", Some("11px")),
        ("<!doctype html>", "4px", "auto", "4px", None),
    ] {
        let doc = donnatella_html::parse(&format!(
            "{doctype}<div id=target style='--bottom:9; left:18'></div>"
        ));
        let target = doc.get_element_by_id("target").unwrap();
        let (styles, pseudos) = engine.compute_all_pseudo(&doc);
        let style = &styles[&target];
        assert_eq!(style.get("top"), Some(top));
        assert_eq!(style.get("right"), Some("4px"));
        assert_eq!(style.get("bottom"), Some(bottom));
        assert_eq!(style.get("left"), Some(left));
        let before = pseudos.get(&(target, donnatella_css::PseudoElement::Before));
        assert_eq!(before.and_then(|style| style.get("left")), pseudo_left);
    }
}

#[test]
fn viewport_variants_resolve_inside_math_and_recompute_on_resize() {
    let doc = donnatella_html::parse(
        "<div id=target style='height:calc(100dvh - 200px);width:25dvw;
        padding:10svmin 5LVMAX;margin:2svh 3lvw'></div>",
    );
    let target = doc.get_element_by_id("target").unwrap();
    let engine = donnatella_css::StyleEngine::new();
    for (width, height, expected) in [
        (800.0, 500.0, [300.0, 200.0, 50.0, 40.0, 10.0, 24.0]),
        (400.0, 700.0, [500.0, 100.0, 40.0, 35.0, 14.0, 12.0]),
    ] {
        engine.set_viewport_width(width);
        engine.set_viewport_height(height);
        let styles = engine.compute_all(&doc);
        let style = &styles[&target];
        for (property, expected) in ["height", "width", "padding-top", "padding-right", "margin-top", "margin-right"]
            .into_iter().zip(expected)
        {
            let tokens = donnatella_css::Tokenizer::tokenize(style.get(property).unwrap());
            assert_eq!(donnatella_css::parse_length(&tokens, 16.0, 16.0, None), Some(expected), "{property}");
        }
    }
}

#[test]
fn viewport_lengths_resolve_after_custom_properties_and_logical_sizing() {
    let doc = donnatella_html::parse(
        "<main style='--spacing: 10vmin'><div id=target style='block-size: 1000vh;          width: 25vw; margin-left: var(--spacing); padding-top: 5VMAX'></div></main>",
    );
    let target = doc.get_element_by_id("target").unwrap();
    let engine = donnatella_css::StyleEngine::new();
    engine.set_viewport_width(800.0);
    engine.set_viewport_height(500.0);
    let styles = engine.compute_all(&doc);
    let style = &styles[&target];
    assert_eq!(style.get("height"), Some("5000px"));
    assert_eq!(style.get("width"), Some("200px"));
    assert_eq!(style.get("margin-left"), Some("50px"));
    assert_eq!(style.get("padding-top"), Some("40px"));
    assert_eq!(style.get("--spacing"), Some("10vmin"));

    engine.set_viewport_width(360.0);
    engine.set_viewport_height(700.0);
    let styles = engine.compute_all(&doc);
    assert_eq!(styles[&target].get("height"), Some("7000px"));
    assert_eq!(styles[&target].get("margin-left"), Some("36px"));
}

#[test]
fn a_selector_list_ranks_by_the_selector_that_matched() {
    let d = doc(r#"<ul class="scopes"><li>x</li></ul><p id="other">y</p>"#);
    let mut engine = StyleEngine::new();
    engine.add_stylesheet_text(".scopes, #other { color: red } .scopes { color: blue }");
    let styles = engine.compute_all(&d);
    let color = |tag: &str| styles[&d.get_elements_by_tag_name(tag)[0]].get("color");
    assert_eq!(color("ul"), Some("blue"));
    assert_eq!(color("p"), Some("red"));
}

#[test]
fn calc_multiplies_and_divides_lengths_by_numbers() {
    let px = |v: &str| parse_length_raw(&Tokenizer::tokenize(v));
    assert_eq!(px("calc(8px/2 + 8px)"), Some(Length::Px(12.0)));
    assert_eq!(px("calc(100px - 2 * 8px * 3 / 4)"), Some(Length::Px(88.0)));
    assert_eq!(px("calc(8px / 0)"), None);
    assert_eq!(px("calc(8px / 2px)"), None);
}

#[test]
fn perceptual_and_mixed_colors_resolve_to_srgb() {
    let color = |text: &str| {
        let c = donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize(text)).unwrap();
        (c.r, c.g, c.b, (c.a * 100.0).round() as u8)
    };
    assert_eq!(color("oklch(1 0 0)"), (255, 255, 255, 100));
    assert_eq!(color("oklch(62.8% 0.25768 29.23)"), (255, 0, 0, 100));
    assert_eq!(color("oklab(0 0 0 / 50%)"), (0, 0, 0, 50));
    assert_eq!(color("lab(100 0 0)"), (255, 255, 255, 100));
    assert_eq!(color("hwb(0 0% 0%)"), (255, 0, 0, 100));
    assert_eq!(color("color-mix(in srgb, red 50%, blue)"), (128, 0, 128, 100));
    assert_eq!(color("color-mix(in oklab, rgb(255, 0, 0) 40%, transparent)"), (255, 0, 0, 40));
    assert_eq!(color("color-mix(in oklch, white, white)"), (255, 255, 255, 100));
}

#[test]
fn registered_properties_have_initial_values() {
    let doc = donnatella_html::parse(
        "<div id=outer style='--shared: 5px; --own: 9px'><p id=inner>x</p></div>",
    );
    let styles = donnatella_css::compute_styles(&doc,
        "@property --line { syntax: '*'; inherits: false; initial-value: solid }
         @property --own { syntax: '*'; inherits: false; initial-value: 1px }
         @property --shared { syntax: '*'; inherits: true; initial-value: 2px }
         div, p { border-left-style: var(--line); width: var(--own); height: var(--shared) }");
    let value = |id: &str, name: &str| {
        let node = doc.style_order().into_iter()
            .find(|&node| doc.get_attribute(node, "id") == Some(id)).unwrap();
        styles[&node].get(name).unwrap().to_string()
    };
    assert_eq!(value("outer", "border-left-style"), "solid");
    assert_eq!(value("outer", "width"), "9px");
    assert_eq!(value("inner", "width"), "1px");
    assert_eq!(value("inner", "height"), "5px");
}

#[test]
fn deeply_nested_color_mixes_are_refused() {
    let text = format!("{}red{}", "color-mix(in srgb, ".repeat(100_000), ", blue)".repeat(100_000));
    assert!(donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize(&text)).is_none());
}

#[test]
fn border_widths_accept_math_functions() {
    let doc = donnatella_html::parse("<div>x</div>");
    let styles = donnatella_css::compute_styles(&doc,
        "div { border-right-style: solid; border-right-width: calc(1px * calc(1 - 0)) }");
    let node = doc.style_order().into_iter().find(|&node| doc.element_name(node) == Some("div")).unwrap();
    assert!(styles[&node].get("border-right-width").is_some_and(|width| width.contains("calc")));
}
