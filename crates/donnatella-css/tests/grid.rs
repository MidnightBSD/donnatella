use donnatella_css::{compute_styles, ComputedStyle};

fn style(css: &str) -> ComputedStyle {
    let doc = donnatella_html::parse("<body><div id=t class=x></div></body>");
    let styles = compute_styles(&doc, css);
    styles[&doc.get_element_by_id("t").unwrap()].clone()
}

fn norm(value: Option<&str>) -> String {
    value.unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ")
        .replace(" )", ")").replace(" ]", "]")
}

#[test]
fn simple_grid_shorthand_expands_and_resets_longhands() {
    let cs = style("#t { grid: 10px 20px / repeat(2, 30px) }");
    assert_eq!(norm(cs.get("grid-template-rows")), "10px 20px");
    assert_eq!(norm(cs.get("grid-template-columns")), "repeat(2, 30px)");
    assert_eq!(cs.get("grid-template-areas"), Some("none"));
    assert_eq!(cs.get("grid-auto-rows"), Some("auto"));
    assert_eq!(cs.get("grid-auto-columns"), Some("auto"));
    assert_eq!(cs.get("grid-auto-flow"), Some("row"));

    let cs = style("#t { grid: auto / subgrid [a] }");
    assert_eq!(cs.get("grid-template-rows"), Some("auto"));
    assert_eq!(norm(cs.get("grid-template-columns")), "subgrid [a]");
}

#[test]
fn grid_shorthand_resets_implicit_grid_properties() {
    let cs = style(r#"
        #t { grid-auto-rows: 20px; grid-auto-columns: 30px; grid-auto-flow: column;
             grid: subgrid / 50px; }
    "#);
    assert_eq!(cs.get("grid-template-rows"), Some("subgrid"));
    assert_eq!(cs.get("grid-template-columns"), Some("50px"));
    assert_eq!(cs.get("grid-template-areas"), Some("none"));
    assert_eq!(cs.get("grid-auto-rows"), Some("auto"));
    assert_eq!(cs.get("grid-auto-columns"), Some("auto"));
    assert_eq!(cs.get("grid-auto-flow"), Some("row"));
}

#[test]
fn grid_placement_shorthands_follow_source_order_and_specificity() {
    let cs = style("#t { grid-column: 1 / 3; grid-column-start: 2 }");
    assert_eq!(cs.get("grid-column-start"), Some("2"));
    assert_eq!(cs.get("grid-column-end"), Some("3"));

    let cs = style("#t { grid-column-start: 2; grid-column: 1 / 3 }");
    assert_eq!(cs.get("grid-column-start"), Some("1"));
    assert_eq!(cs.get("grid-column-end"), Some("3"));

    let cs = style("#t { grid-column: 1 / 3 } .x { grid-column-start: 2 }");
    assert_eq!(cs.get("grid-column-start"), Some("1"), "the id shorthand has higher specificity");
    assert_eq!(cs.get("grid-column-end"), Some("3"));

    let cs = style("#t { grid-row: 2; grid-row-end: 4 }");
    assert_eq!(cs.get("grid-row-start"), Some("2"));
    assert_eq!(cs.get("grid-row-end"), Some("4"));
}

#[test]
fn grid_area_applies_omitted_value_rules() {
    let cs = style("#t { grid-area: header }");
    for name in ["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"] {
        assert_eq!(cs.get(name), Some("header"), "{name}");
    }

    let cs = style("#t { grid-area: a / b }");
    assert_eq!(cs.get("grid-row-start"), Some("a"));
    assert_eq!(cs.get("grid-column-start"), Some("b"));
    assert_eq!(cs.get("grid-row-end"), Some("a"));
    assert_eq!(cs.get("grid-column-end"), Some("b"));

    let cs = style("#t { grid-area: 1 / 2 }");
    assert_eq!(cs.get("grid-row-start"), Some("1"));
    assert_eq!(cs.get("grid-column-start"), Some("2"));
    assert_eq!(cs.get("grid-row-end"), Some("auto"));
    assert_eq!(cs.get("grid-column-end"), Some("auto"));

    let cs = style("#t { grid-area: a / 2 / c }");
    assert_eq!(cs.get("grid-row-start"), Some("a"));
    assert_eq!(cs.get("grid-column-start"), Some("2"));
    assert_eq!(cs.get("grid-row-end"), Some("c"));
    assert_eq!(cs.get("grid-column-end"), Some("auto"));
}

#[test]
fn grid_css_wide_keywords_resolve_to_computed_values() {
    let cs = style("#t { grid: inherit }");
    for (name, initial) in [
        ("grid-template-rows", "none"),
        ("grid-template-columns", "none"),
        ("grid-template-areas", "none"),
        ("grid-auto-rows", "auto"),
        ("grid-auto-columns", "auto"),
        ("grid-auto-flow", "row"),
    ] {
        assert_eq!(cs.get(name), Some(initial), "{name}");
    }

    let cs = style("#t { grid-column: initial }");
    assert_eq!(cs.get("grid-column-start"), Some("auto"));
    assert_eq!(cs.get("grid-column-end"), Some("auto"));

    let cs = style("#t { grid-area: unset }");
    for name in ["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"] {
        assert_eq!(cs.get(name), Some("auto"), "{name}");
    }

    let cs = style("#t { grid-column: revert }");
    assert_eq!(cs.get("grid-column-start").unwrap_or("auto"), "auto");
    assert_eq!(cs.get("grid-column-end").unwrap_or("auto"), "auto");
}

#[test]
fn grid_inherit_reads_the_parents_computed_longhands() {
    let doc = donnatella_html::parse(
        "<body style='grid-template-columns: 75px; grid-auto-flow: column; grid-area: 2 / 4'><div id=t></div></body>",
    );
    let styles = compute_styles(&doc, "#t { grid: inherit; grid-area: inherit }");
    let cs = &styles[&doc.get_element_by_id("t").unwrap()];
    assert_eq!(cs.get("grid-template-columns"), Some("75px"));
    assert_eq!(cs.get("grid-auto-flow"), Some("column"));
    assert_eq!(cs.get("grid-row-start"), Some("2"));
    assert_eq!(cs.get("grid-column-start"), Some("4"));
    assert_eq!(cs.get("grid-row-end"), Some("auto"));
    assert_eq!(cs.get("grid-column-end"), Some("auto"));
}

#[test]
fn grid_template_only_sets_explicit_tracks() {
    let cs = style(r#"
        #t { grid-auto-rows: 22px; grid-auto-columns: 31px; grid-auto-flow: column;
             grid-template-areas: "old"; grid-template: 10px auto / repeat(2, 30px);
             grid-template-rows: 21px; }
    "#);
    assert_eq!(cs.get("grid-template-rows"), Some("21px"));
    assert_eq!(norm(cs.get("grid-template-columns")), "repeat(2, 30px)");
    assert_eq!(cs.get("grid-template-areas"), Some("none"));
    assert_eq!(cs.get("grid-auto-rows"), Some("22px"));
    assert_eq!(cs.get("grid-auto-columns"), Some("31px"));
    assert_eq!(cs.get("grid-auto-flow"), Some("column"));

    let cs = style("#t { grid-template-columns: 90px; grid-auto-flow: column; grid-template: none }");
    assert_eq!(cs.get("grid-template-columns"), Some("none"));
    assert_eq!(cs.get("grid-auto-flow"), Some("column"));
}

#[test]
fn grid_template_area_rows_include_default_sizes_and_line_names() {
    let cs = style(r#"
        #t { grid-template: [head] "a a" [head-end] [body] "b c" minmax(20px, 1fr) [end] / 35px 1fr; }
    "#);
    assert_eq!(norm(cs.get("grid-template-rows")), "[head] auto [head-end body] minmax(20px, 1fr) [end]");
    assert_eq!(norm(cs.get("grid-template-areas")), r#""a a" "b c""#);
    assert_eq!(norm(cs.get("grid-template-columns")), "35px 1fr");

    let cs = style(r#"#t { grid-auto-rows: 22px; grid: "a" 20px; }"#);
    assert_eq!(cs.get("grid-template-rows"), Some("20px"));
    assert_eq!(cs.get("grid-template-columns"), Some("none"));
    assert_eq!(cs.get("grid-auto-rows"), Some("auto"));
}

#[test]
fn invalid_grid_template_does_not_reset_prior_longhands() {
    for value in &[
        "", "auto", "auto / ", "auto / 10px / 20px", r#""a" / none"#,
        r#""a" repeat(2, auto)"#, r#""a" "b c""#, r#""a a" "a b""#,
        r#""a" [after] 10px"#, r#""a" / repeat(2, 10px)"#,
    ] {
        let cs = style(&format!("#t {{ grid-template-rows: 33px; grid-template: {value}; }}"));
        assert_eq!(cs.get("grid-template-rows"), Some("33px"), "{value}");
    }
}

#[test]
fn grid_template_keeps_each_subgrid_line_name_set() {
    let cs = style("#t { grid-template: subgrid [] [next] / subgrid [start] [] }");
    assert_eq!(norm(cs.get("grid-template-rows")), "subgrid [] [next]");
    assert_eq!(norm(cs.get("grid-template-columns")), "subgrid [start] []");
}
