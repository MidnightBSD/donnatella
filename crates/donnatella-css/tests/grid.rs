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
