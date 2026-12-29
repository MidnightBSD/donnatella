//! Inline CSSOM for the inset shorthand families.

use donnatella_css::{inset, parser::parse_declarations, values::{Declaration, tokens_to_string}};

use super::{declarations, split};

struct Specified {
    text: String,
    important: bool,
    pending: bool,
}

pub(super) fn read(style: &str, name: &str, quirks: bool) -> Option<(String, bool)> {
    let properties = inset::properties(name)?;
    let mut values: Vec<Option<Specified>> = properties.iter().map(|_| None).collect();
    for declaration in parse_declarations(style) {
        let pending = inset::pending(&declaration.value);
        let expanded = if pending {
            let Some(properties) = inset::properties(&declaration.name) else { continue };
            properties.iter().map(|&name| Declaration { name: name.into(), ..declaration.clone() }).collect()
        } else {
            let Some(expanded) = inset::expand(&declaration, quirks) else { continue };
            expanded
        };
        for component in expanded {
            let Some(index) = properties.iter().position(|&property| property == component.name)
            else { continue };
            if component.important || values[index].as_ref().is_none_or(|value| !value.important) {
                values[index] = Some(Specified {
                    text: if pending { tokens_to_string(&component.value) } else { inset::specified(&component.value) },
                    important: component.important,
                    pending: pending && component.name != declaration.name,
                });
            }
        }
    }
    let values = values.into_iter().collect::<Option<Vec<_>>>()?;
    let first = values.first()?;
    if values.iter().any(|value| value.important != first.important) {
        return None;
    }
    if values.iter().any(|value| value.pending) {
        if properties.len() == 1 {
            return Some((String::new(), first.important));
        }
        return values.iter().all(|value| value.pending && value.text == first.text)
            .then(|| (first.text.clone(), first.important));
    }
    let texts: Vec<_> = values.iter().map(|value| value.text.as_str()).collect();
    Some((inset::serialize(&texts)?, first.important))
}

pub(super) fn write(style: &str, name: &str, value: &str, important: bool, quirks: bool) -> Option<String> {
    let properties = inset::properties(name)?;
    let incoming = if value.is_empty() {
        None
    } else {
        let parsed = parse_declarations(&format!("{name}: {value}"));
        let [declaration] = parsed.as_slice() else { return None };
        if declaration.important { return None; }
        if inset::pending(&declaration.value) {
            Some(tokens_to_string(&declaration.value))
        } else {
            let components: Vec<_> = inset::expand(declaration, quirks)?.iter()
                .map(|component| inset::specified(&component.value)).collect();
            let parts: Vec<_> = components.iter().map(String::as_str).collect();
            Some(inset::serialize(&parts)?)
        }
    };
    let mut kept = Vec::new();
    for raw in declarations(style) {
        let related = split(raw).and_then(|(key, _)| inset::properties(&key.to_ascii_lowercase()));
        let Some(related) = related.filter(|other| other.iter().any(|key| properties.contains(key))) else {
            kept.push(raw.trim().to_owned());
            continue;
        };
        if related.iter().all(|key| properties.contains(key)) {
            continue;
        }
        let parsed = parse_declarations(raw);
        if let [declaration] = parsed.as_slice() {
            if inset::pending(&declaration.value) {
                kept.push(raw.trim().to_owned());
            } else if let Some(expanded) = inset::expand(declaration, quirks) {
                for component in expanded {
                    if !properties.contains(&component.name.as_str()) {
                        kept.push(declaration_text(&component.name, &inset::specified(&component.value), component.important));
                    }
                }
            }
        }
    }
    if let Some(incoming) = incoming {
        kept.push(declaration_text(name, &incoming, important));
    }
    Some(kept.join("; "))
}

fn declaration_text(name: &str, value: &str, important: bool) -> String {
    let priority = if important { " !important" } else { "" };
    format!("{name}: {value}{priority}")
}
