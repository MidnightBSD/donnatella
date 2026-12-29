//! `element.style`: a proxy over the `style` attribute, so that reading or
//! assigning any CSS property (`style.width`, `style['margin-left']`) works.

use crate::bindings::{ElCap, ElementData};
use boa_engine::gc::{Finalize, Trace};
use boa_engine::object::builtins::{JsProxyBuilder, JsWeakMap};
use boa_engine::object::{FunctionObjectBuilder, JsObject};
use boa_engine::property::PropertyDescriptor;
use boa_engine::{Context, JsArgs, JsData, JsResult, JsString, JsSymbol, JsValue, js_string};
use donnatella_layout::box_tree::Display;

mod computed;
mod grid_template;
mod insets;
pub(crate) use computed::computed;

#[derive(Trace, Finalize, JsData)]
struct InlineStyleObjects(JsWeakMap);

/// Keep the style declaration stable while the element wrapper is live.
pub(crate) fn object(element: &JsObject, cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    if !ctx.has_data::<InlineStyleObjects>() {
        let styles = JsWeakMap::new(ctx);
        ctx.insert_data(InlineStyleObjects(styles));
    }
    let styles = ctx.get_data::<InlineStyleObjects>().expect("inline style cache").0.clone();
    let cached = styles.get(element, ctx)?;
    if !cached.is_undefined() {
        return Ok(cached);
    }
    let target = JsObject::from_proto_and_data(
        Some(declaration_prototype(ctx)?),
        ElementData {
            identity: cap.identity.clone(),
        },
    );
    target.define_property_or_throw(
        JsSymbol::to_string_tag(),
        PropertyDescriptor::builder().value(js_string!("CSSStyleProperties")).configurable(true).build(),
        ctx,
    )?;
    for (name, method) in [
        ("setProperty", set_property as Method),
        ("getPropertyValue", get_property),
        ("getPropertyPriority", get_property_priority),
        ("removeProperty", remove_property),
    ] {
        let function = crate::bindings::element_native(method, cap);
        let function = FunctionObjectBuilder::new(ctx.realm(), function).build();
        target.create_data_property_or_throw(JsString::from(name), function, ctx)?;
    }
    let proxy = JsProxyBuilder::new(target).get(get_trap).has(has_trap).set(set_trap).build(ctx)?;
    let style = JsValue::from(JsObject::from(proxy));
    styles.set(element, style.clone(), ctx)?;
    Ok(style)
}

fn declaration_prototype(ctx: &mut Context) -> JsResult<JsObject> {
    let global = ctx.global_object();
    let interface = global.get(js_string!("CSSStyleProperties"), ctx)?;
    let prototype = match interface.as_object() {
        Some(interface) => interface.get(js_string!("prototype"), ctx)?.as_object(),
        None => None,
    };
    Ok(prototype.unwrap_or_else(|| ctx.intrinsics().constructors().object().prototype()))
}

type Method = fn(&JsValue, &[JsValue], &ElCap, &mut Context) -> JsResult<JsValue>;

/// `backgroundColor` and `cssFloat` to their CSS property names.
fn css_name(key: &str) -> String {
    if key.starts_with("--") {
        return key.to_string();
    }
    if key == "cssFloat" {
        return "float".to_string();
    }
    let mut name = String::with_capacity(key.len() + 4);
    for c in key.chars() {
        if c.is_ascii_uppercase() {
            name.push('-');
        }
        name.push(c.to_ascii_lowercase());
    }
    name
}

/// Split a declaration list on the `;` that are not inside quotes or brackets.
fn declarations(style: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut depth, mut quote, mut escaped) = (0, 0usize, None, false);
    for (i, c) in style.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (c, quote) {
            ('\\', _) => escaped = true,
            (c, Some(q)) if c == q => quote = None,
            (_, Some(_)) => {}
            ('"' | '\'', None) => quote = Some(c),
            ('(', None) => depth += 1,
            (')', None) => depth = depth.saturating_sub(1),
            (';', None) if depth == 0 => {
                parts.push(&style[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&style[start..]);
    parts.retain(|p| !p.trim().is_empty());
    parts
}

fn split(declaration: &str) -> Option<(&str, &str)> {
    let (name, value) = declaration.split_once(':')?;
    Some((name.trim(), value.trim()))
}

fn attribute(cap: &ElCap) -> String {
    cap.host.doc.borrow().get_attribute(cap.node, "style").unwrap_or("").to_string()
}

fn inset_quirks(cap: &ElCap) -> bool {
    cap.host.doc.borrow().quirks_mode == donnatella_dom::QuirksMode::Quirks
}

fn table_value(style: &str, name: &str) -> Option<(String, bool)> {
    donnatella_css::parser::parse_declarations(style).iter()
        .filter(|decl| decl.name == name)
        .filter_map(|decl| {
            donnatella_css::table_values::specified(name, &decl.value)
                .map(|value| (value, decl.important))
        })
        .max_by_key(|(_, important)| *important)
}

fn value_of(cap: &ElCap, name: &str) -> String {
    let style = attribute(cap);
    if grid_template::handles(name) {
        return grid_template::read(&style, name).map(|(value, _)| value).unwrap_or_default();
    }
    if donnatella_css::inset::properties(name).is_some() {
        return insets::read(&style, name, inset_quirks(cap)).map(|(value, _)| value).unwrap_or_default();
    }
    if donnatella_css::table_values::initial(name).is_some() {
        return table_value(&style, name).map(|(value, _)| value).unwrap_or_default();
    }
    declarations(&style)
        .into_iter()
        .rev()
        .filter_map(split)
        .filter(|(k, _)| k.eq_ignore_ascii_case(name))
        .find_map(|(_, value)| match name {
            "ruby-align" => donnatella_css::parse_ruby_align(value),
            "ruby-overhang" => donnatella_css::parse_ruby_overhang(value),
            "ruby-position" => donnatella_css::parse_ruby_position(value),
            _ if donnatella_css::is_overscroll_behavior(name) =>
                donnatella_css::parse_overscroll_behavior(name, value),
            _ => Some(value.to_owned()),
        })
        .unwrap_or_default()
}

/// Replace (or with an empty value, remove) one declaration. Invalid names,
/// and values that would add further declarations, are ignored.
fn write(cap: &ElCap, name: &str, value: &str, important: bool) {
    let value = value.trim();
    let valid_name = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid_name || declarations(value).len() > 1 || value.ends_with(';') {
        return;
    }
    if donnatella_css::parse::accepts_inline_fit_content_limit(name) {
        let tokens = donnatella_css::Tokenizer::tokenize(value);
        if matches!(tokens.first(), Some(donnatella_css::Token::Function(name)) if name.eq_ignore_ascii_case("fit-content"))
            && !donnatella_css::parse::valid_fit_content_limit(&tokens)
        {
            return;
        }
    }
    if grid_template::handles(name) {
        let old = attribute(cap);
        if let Some(style) = grid_template::write(&old, name, value, important).filter(|style| style != &old) {
            cap.host.doc.borrow_mut().set_attribute(cap.node, "style", &style);
            cap.host.mark_dirty();
        }
        return;
    }
    if donnatella_css::inset::properties(name).is_some() {
        let old = attribute(cap);
        if let Some(style) = insets::write(&old, name, value, important, inset_quirks(cap)).filter(|style| style != &old) {
            cap.host.doc.borrow_mut().set_attribute(cap.node, "style", &style);
            cap.host.mark_dirty();
        }
        return;
    }
    let validated;
    let ruby_parser: Option<fn(&str) -> Option<String>> = match name {
        "ruby-align" => Some(donnatella_css::parse_ruby_align),
        "ruby-overhang" => Some(donnatella_css::parse_ruby_overhang),
        "ruby-position" => Some(donnatella_css::parse_ruby_position),
        _ => None,
    };
    let value = if let Some(parse) = ruby_parser.filter(|_| !value.is_empty()) {
        let Some(parsed) = parse(value) else { return };
        validated = parsed;
        validated.as_str()
    } else if donnatella_css::is_overscroll_behavior(name) && !value.is_empty() {
        let Some(parsed) = donnatella_css::parse_overscroll_behavior(name, value) else { return };
        validated = parsed;
        validated.as_str()
    } else if donnatella_css::table_values::initial(name).is_some() && !value.is_empty() {
        let tokens = donnatella_css::Tokenizer::tokenize(value);
        let Some(parsed) = donnatella_css::table_values::specified(name, &tokens) else { return };
        validated = parsed;
        validated.as_str()
    } else {
        value
    };
    let style = attribute(cap);
    let mut kept: Vec<String> = declarations(&style)
        .into_iter()
        .filter(|d| !split(d).is_some_and(|(k, _)| k.eq_ignore_ascii_case(name)))
        .map(|d| d.trim().to_string())
        .collect();
    if !value.is_empty() {
        let priority = if important && donnatella_css::table_values::initial(name).is_some() {
            " !important"
        } else {
            ""
        };
        kept.push(format!("{name}: {value}{priority}"));
    }
    let merged = kept.join("; ");
    if merged != style {
        cap.host.doc.borrow_mut().set_attribute(cap.node, "style", &merged);
        cap.host.mark_dirty();
    }
}

fn text(value: &JsValue, ctx: &mut Context) -> JsResult<String> {
    if value.is_null_or_undefined() {
        return Ok(String::new());
    }
    Ok(value.to_string(ctx)?.to_std_string_escaped())
}

fn set_property(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(args.get_or_undefined(0), ctx)?.to_ascii_lowercase();
    let value = text(args.get_or_undefined(1), ctx)?;
    let priority = if grid_template::handles(&name) || donnatella_css::inset::properties(&name).is_some()
        || donnatella_css::table_values::initial(&name).is_some()
    {
        text(args.get_or_undefined(2), ctx)?
    } else {
        String::new()
    };
    let important = priority.eq_ignore_ascii_case("important");
    if value.trim().is_empty() || priority.is_empty() || important {
        write(cap, &name, &value, important);
    }
    Ok(JsValue::undefined())
}

fn get_property(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(args.get_or_undefined(0), ctx)?.to_ascii_lowercase();
    Ok(JsValue::from(JsString::from(value_of(cap, &name))))
}

fn get_property_priority(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(args.get_or_undefined(0), ctx)?.to_ascii_lowercase();
    let style = attribute(cap);
    let important = if grid_template::handles(&name) {
        grid_template::read(&style, &name).is_some_and(|(_, important)| important)
    } else if donnatella_css::inset::properties(&name).is_some() {
        insets::read(&style, &name, inset_quirks(cap)).is_some_and(|(_, important)| important)
    } else if donnatella_css::table_values::initial(&name).is_some() {
        table_value(&style, &name).is_some_and(|(_, important)| important)
    } else {
        donnatella_css::parser::parse_declarations(&style).iter()
            .any(|declaration| declaration.name == name && declaration.important)
    };
    Ok(if important { js_string!("important") } else { js_string!("") }.into())
}

fn remove_property(_: &JsValue, args: &[JsValue], cap: &ElCap, ctx: &mut Context) -> JsResult<JsValue> {
    let name = text(args.get_or_undefined(0), ctx)?.to_ascii_lowercase();
    let old = value_of(cap, &name);
    write(cap, &name, "", false);
    Ok(JsValue::from(JsString::from(old)))
}

fn target_cap(target: &JsValue) -> Option<(JsObject, ElCap)> {
    let object = target.as_object()?;
    let cap = object.downcast_ref::<ElementData>().map(|d| ElCap::from_data(&d))?;
    Some((object.clone(), cap))
}

fn get_trap(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((target, cap)) = target_cap(args.get_or_undefined(0)) else {
        return Ok(JsValue::undefined());
    };
    let key = args.get_or_undefined(1);
    let property = key.to_property_key(ctx)?;
    if key.is_symbol() || target.has_property(property.clone(), ctx)? {
        return target.get(property, ctx);
    }
    let key = text(key, ctx)?;
    let value = if key == "cssText" {
        attribute(&cap)
    } else {
        value_of(&cap, &css_name(&key))
    };
    Ok(JsValue::from(JsString::from(value)))
}

/// `'transform' in element.style`: how pages ask which properties exist.
fn has_trap(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((target, _)) = target_cap(args.get_or_undefined(0)) else {
        return Ok(false.into());
    };
    let key = args.get_or_undefined(1);
    let property = key.to_property_key(ctx)?;
    if target.has_property(property, ctx)? {
        return Ok(true.into());
    }
    if key.is_symbol() {
        return Ok(false.into());
    }
    let name = text(key, ctx)?;
    Ok((name == "cssText" || donnatella_css::properties::is_property(&css_name(&name))).into())
}

fn computed_value(cap: &ElCap, name: &str) -> String {
    if let Some(properties) = donnatella_css::inset::properties(name) {
        use donnatella_css::{inset, parse_length_raw, Tokenizer};
        cap.host.element_boxes();
        let root = cap.host.doc.borrow().document_element();
        let geometry = cap.host.geometry.borrow();
        let style = geometry.styles.get(&cap.node);
        let font = |style: Option<&donnatella_css::ComputedStyle>| style.and_then(|style| style.get("font-size"))
            .and_then(|size| parse_length_raw(&Tokenizer::tokenize(size)))
            .map_or(16.0, |size| size.to_px(16.0, 16.0, None));
        let em = font(style);
        let rem = font(root.and_then(|node| geometry.styles.get(&node)));
        let values: Vec<_> = properties.iter().map(|property| {
            let value = style.and_then(|style| style.get(property)).unwrap_or("auto");
            inset::computed(&Tokenizer::tokenize(value), em, rem)
        }).collect();
        let values: Vec<_> = values.iter().map(String::as_str).collect();
        return inset::serialize(&values).unwrap_or_default();
    }
    if matches!(name, "overflow" | "overflow-x" | "overflow-y") {
        cap.host.element_boxes();
        let geometry = cap.host.geometry.borrow();
        let style = geometry.styles.get(&cap.node);
        let axes = ["overflow-x", "overflow-y"].map(|axis| {
            style.and_then(|style| style.get(axis))
                .filter(|value| !matches!(*value, "initial" | "unset"))
                .unwrap_or("visible")
        });
        let [x, y] = [0, 1].map(|axis| match (axes[axis], axes[1 - axis]) {
            (value, "visible" | "clip") => value,
            ("visible", _) => "auto",
            ("clip", _) => "hidden",
            (value, _) => value,
        });
        return match name {
            "overflow-x" => x.into(),
            "overflow-y" => y.into(),
            _ if x != y => format!("{x} {y}"),
            _ => x.into(),
        };
    }
    if donnatella_css::is_overscroll_behavior(name) {
        cap.host.element_boxes();
        let geometry = cap.host.geometry.borrow();
        let style = geometry.styles.get(&cap.node);
        let keyword = |property| match style.and_then(|style| style.get(property))
            .map(str::to_ascii_lowercase).as_deref()
        {
            Some("contain") => "contain",
            Some("none") => "none",
            Some("chain") => "chain",
            _ => "auto",
        };
        if name == "overscroll-behavior" {
            let x = keyword("overscroll-behavior-x");
            let y = keyword("overscroll-behavior-y");
            return if x == y { x.into() } else { format!("{x} {y}") };
        }
        return keyword(name).into();
    }
    let sides = match name {
        "padding" => Some(["padding-top", "padding-right", "padding-bottom", "padding-left"]),
        "border-color" => Some(["border-top-color", "border-right-color", "border-bottom-color", "border-left-color"]),
        "border-style" => Some(["border-top-style", "border-right-style", "border-bottom-style", "border-left-style"]),
        "border-width" => Some(["border-top-width", "border-right-width", "border-bottom-width", "border-left-width"]),
        _ => None,
    };
    if let Some(sides) = sides {
        let sides = sides.map(|side| computed_value(cap, side));
        let [top, right, bottom, left] = &sides;
        let count = if left != right { 4 }
            else if bottom != top { 3 }
            else if right != top { 2 }
            else { 1 };
        return sides[..count].join(" ");
    }
    let margins = match name {
        "margin-block" => Some(["margin-block-start", "margin-block-end"]),
        "margin-inline" => Some(["margin-inline-start", "margin-inline-end"]),
        _ => None,
    };
    if let Some(margins) = margins {
        let [start, end] = margins.map(|name| computed_value(cap, name));
        return if start == end { start } else { format!("{start} {end}") };
    }
    let name = if donnatella_css::logical::is_box_property(name) {
        cap.host.physical_box_property(cap.node, name).unwrap_or(name)
    } else {
        name
    };
    if matches!(name, "min-width" | "min-height" | "max-width" | "max-height") {
        if let Some(value) = cap.host.computed_size_limit(cap.node, name) {
            return value;
        }
    }
    if name.starts_with("--") {
        cap.host.element_boxes();
        return cap.host.geometry.borrow().styles.get(&cap.node)
            .and_then(|style| style.custom.get(name)).cloned().unwrap_or_default();
    }
    if name == "background-image" {
        cap.host.element_boxes();
        let geometry = cap.host.geometry.borrow();
        return donnatella_render::computed_background_image(&cap.host.doc.borrow(), geometry.styles.get(&cap.node));
    }
    if name == "background-color" {
        if let Some(value) = cap.host.computed_cascaded_value(cap.node, name, "transparent") {
            return resolved_color(&value).unwrap_or(value);
        }
    }
    if name == "color" {
        if let Some(value) = cap.host.computed_color(cap.node) {
            return value;
        }
    }
    if matches!(name, "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color") {
        if let Some(value) = cap.host.computed_cascaded_value(cap.node, name, "currentcolor") {
            if value.eq_ignore_ascii_case("currentcolor") {
                return computed_value(cap, "color");
            }
            return resolved_color(&value).unwrap_or(value);
        }
    }
    if name == "display" && cap.host.doc.borrow().hides_noscript(cap.node) {
        return "none".to_string();
    }
    if name == "display" {
        if let Some(value) = cap.host.computed_cascaded_value(cap.node, name, "inline") {
            if matches!(value.as_str(), "ruby" | "block ruby" | "ruby-base" | "ruby-text" |
                "ruby-base-container" | "ruby-text-container"
                // kinds the box tree does not keep apart
                | "grid" | "inline-grid" | "inline-table" | "contents" | "flow-root" | "table-caption"
                | "table-row-group" | "table-header-group" | "table-footer-group")
            {
                return value;
            }
            let legend = cap.host.doc.borrow().is_html_element(cap.node, "legend");
            if legend && cap.host.element_box(cap.node).is_some_and(|rect| rect.rendered_legend) {
                return if value == "flow" { "block".to_owned() } else { value };
            }
        }
    }
    if name == "transform" {
        // Per spec getComputedStyle returns the resolved matrix, not the
        // specified function list.
        return cap.host.computed_transform_value(cap.node).unwrap_or_else(|| "none".to_string());
    }
    if matches!(name, "font-size" | "font-family") {
        if let Some(value) = cap.host.computed_font_value(cap.node, name) {
            return value;
        }
    }
    if name == "writing-mode" {
        return cap.host.computed_cascaded_value(cap.node, name, "horizontal-tb")
            .map_or_else(|| "horizontal-tb".into(), |value| value.to_ascii_lowercase());
    }
    if name == "aspect-ratio" {
        return cap.host.computed_cascaded_value(cap.node, name, "auto")
            .and_then(|value| donnatella_css::parse_aspect_ratio(&donnatella_css::Tokenizer::tokenize(&value)))
            .map_or_else(|| "auto".into(), |ratio| ratio.to_string());
    }
    if name == "cursor" {
        let value = cap.host.computed_cascaded_value(cap.node, name, "auto");
        let Some(cursor) = value.as_deref().and_then(donnatella_css::cursor::CursorValue::parse) else {
            return "auto".to_owned();
        };
        let doc = cap.host.doc.borrow();
        let address = doc.url.as_deref().and_then(|url| donnatella_net::Url::parse(url).ok());
        let base = donnatella_render::resolve_document_base(&doc, address.as_ref());
        return cursor.to_css(|url| {
            donnatella_net::Url::parse_with_base(url, base.as_ref())
                .map_or_else(|_| url.to_owned(), |url| url.to_string())
        });
    }
    let initial_keyword = match name {
        "appearance" => Some("none"),
        "background-clip" => Some("border-box"),
        "ruby-align" => Some("space-around"),
        "ruby-overhang" => Some("auto"),
        "ruby-position" => Some("alternate"),
        "float" => Some("none"),
        "counter-increment" | "counter-reset" | "counter-set" => Some("none"),
        "list-style-position" => Some("outside"),
        "list-style-type" => Some("disc"),
        "position" => Some("static"),
        "vertical-align" => Some("baseline"),
        "unicode-bidi" => Some("normal"),
        "white-space" => Some("normal"),
        "text-align" => Some("start"),
        "text-transform" => Some("none"),
        "visibility" | "content-visibility" => Some("visible"),
        "z-index" => Some("auto"),
        _ => None,
    };
    if let Some(initial) = initial_keyword.or_else(|| donnatella_css::table_values::initial(name)) {
        return cap.host.computed_cascaded_value(cap.node, name, initial)
            .unwrap_or_else(|| initial.into());
    }
    let Some(rect) = cap.host.element_box(cap.node) else {
        if name == "display" {
            if let Some(value) = cap.host.computed_cascaded_value(cap.node, name, "inline") {
                return value;
            }
        }
        if matches!(name, "width" | "height") {
            if let Some(value) = cap.host.computed_cascaded_value(cap.node, name, "auto") {
                return value;
            }
        }
        if matches!(name, "padding-top" | "padding-right" | "padding-bottom" | "padding-left") {
            if let Some(value) = cap.host.computed_cascaded_value(cap.node, name, "0px") {
                return value;
            }
        }
        if matches!(name, "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style") {
            return cap.host.computed_cascaded_value(cap.node, name, "none")
                .map_or_else(|| "none".into(), |value| value.to_ascii_lowercase());
        }
        return value_of(cap, name);
    };
    let px = |value: f64| format!("{}px", (value * 100.0).round() / 100.0);
    let edge = |name: &str| ["top", "right", "bottom", "left"].iter().position(|&side| side == name);
    let inline = rect.display.is_none();
    match name {
        "width" | "height" if inline => "auto".to_string(),
        "width" => px(rect.content_width()),
        "height" => px(rect.content_height()),
        "box-sizing" => "content-box".to_string(),
        "display" => match rect.display {
            None | Some(Display::Inline) => "inline",
            Some(Display::InlineBlock) => "inline-block",
            Some(Display::ListItem) => "list-item",
            Some(Display::Flex) => "flex",
            Some(Display::InlineFlex) => "inline-flex",
            Some(Display::Table) => "table",
            Some(Display::TableRow) => "table-row",
            Some(Display::TableCell) => "table-cell",
            Some(_) => "block",
        }
        .to_string(),
        _ => {
            if let Some(i) = name.strip_prefix("padding-").and_then(edge) {
                px(rect.padding[i])
            } else if let Some(i) = name.strip_prefix("margin-").and_then(edge) {
                px(rect.margin[i])
            } else if let Some(i) = name
                .strip_prefix("border-")
                .and_then(|rest| rest.strip_suffix("-width"))
                .and_then(edge)
            {
                px(rect.css_border_width[i])
            } else if let Some(i) = name.strip_prefix("border-")
                .and_then(|rest| rest.strip_suffix("-style")).and_then(edge)
            {
                rect.css_border_style[i].to_css().into()
            } else {
                value_of(cap, name)
            }
        }
    }
}

pub(crate) fn resolved_color(value: &str) -> Option<String> {
    let tokens = donnatella_css::Tokenizer::tokenize(value);
    if let Some(relative) = donnatella_css::computed_relative_rgb(&tokens) {
        return Some(relative);
    }
    let donnatella_css::Color { r, g, b, a } = donnatella_css::parse_color(&tokens)?;
    Some(if a == 1.0 {
        format!("rgb({r}, {g}, {b})")
    } else {
        format!("rgba({r}, {g}, {b}, {a})")
    })
}

fn set_trap(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((_, cap)) = target_cap(args.get_or_undefined(0)) else {
        return Ok(JsValue::from(false));
    };
    if args.get_or_undefined(1).is_symbol() {
        return Ok(JsValue::from(false));
    }
    let key = text(args.get_or_undefined(1), ctx)?;
    let value = text(args.get_or_undefined(2), ctx)?;
    if key == "cssText" {
        cap.host.doc.borrow_mut().set_attribute(cap.node, "style", &value);
        cap.host.mark_dirty();
    } else {
        write(&cap, &css_name(&key), &value, false);
    }
    crate::bindings::finish_dom_operation(&cap.host, ctx);
    Ok(JsValue::from(true))
}
