//! Specified values of the explicit grid template and its three longhands.

use donnatella_css::parser::parse_declarations;
use donnatella_css::{
    GRID_TEMPLATE_LONGHANDS, grid_template_longhand, grid_template_longhands, grid_template_pending,
    serialize_grid_template,
    values::Declaration,
};

use super::{declarations, split};

const SHORTHAND: &str = "grid-template";

fn longhand_index(name: &str) -> Option<usize> {
    GRID_TEMPLATE_LONGHANDS.iter().position(|&longhand| name.eq_ignore_ascii_case(longhand))
}

pub(super) fn handles(name: &str) -> bool {
    name.eq_ignore_ascii_case(SHORTHAND) || longhand_index(name).is_some()
}

fn expand(declaration: &Declaration) -> Option<[Option<String>; 3]> {
    if declaration.name.eq_ignore_ascii_case(SHORTHAND) {
        return Some(grid_template_longhands(&declaration.value)?.map(Some));
    }
    let index = longhand_index(&declaration.name)?;
    let mut values = [None, None, None];
    values[index] = Some(grid_template_longhand(&declaration.name, &declaration.value)?);
    Some(values)
}

fn pending(declaration: &Declaration) -> Option<String> {
    declaration.name.eq_ignore_ascii_case(SHORTHAND)
        .then(|| grid_template_pending(&declaration.value)).flatten()
}

struct Value {
    text: String,
    important: bool,
    pending: bool,
}

pub(super) fn read(style: &str, name: &str) -> Option<(String, bool)> {
    let mut specified: [Option<Value>; 3] = Default::default();
    for declaration in parse_declarations(style) {
        let pending = pending(&declaration);
        let values = match &pending {
            Some(value) => std::array::from_fn(|_| Some(value.clone())),
            None => match expand(&declaration) {
                Some(values) => values,
                None => continue,
            },
        };
        for (slot, value) in specified.iter_mut().zip(values) {
            if let Some(text) = value.filter(|_| {
                declaration.important || slot.as_ref().is_none_or(|value| !value.important)
            }) {
                *slot = Some(Value { text, important: declaration.important, pending: pending.is_some() });
            }
        }
    }
    if let Some(index) = longhand_index(name) {
        let value = specified[index].take()?;
        return Some((if value.pending { String::new() } else { value.text }, value.important));
    }
    let [Some(rows), Some(columns), Some(areas)] = specified else { return None };
    if rows.important != columns.important || rows.important != areas.important {
        return None;
    }
    if rows.pending || columns.pending || areas.pending {
        return (rows.pending && columns.pending && areas.pending
            && rows.text == columns.text && rows.text == areas.text).then_some((rows.text, rows.important));
    }
    Some((serialize_grid_template([&rows.text, &columns.text, &areas.text])?, rows.important))
}

fn declaration_text(name: &str, value: &str, important: bool) -> String {
    let priority = if important { " !important" } else { "" };
    format!("{name}: {value}{priority}")
}

pub(super) fn write(style: &str, name: &str, value: &str, important: bool) -> Option<String> {
    let replaces = longhand_index(name);
    let mut incoming = [None, None, None];
    let mut incoming_pending = None;
    if !value.is_empty() {
        let parsed = parse_declarations(&format!("{name}: {value}"));
        let [declaration] = parsed.as_slice() else { return None };
        if declaration.important {
            return None;
        }
        incoming_pending = pending(declaration);
        if incoming_pending.is_none() {
            incoming = expand(declaration)?;
        }
    }

    let replaces = |index| replaces.is_none_or(|only| only == index);
    let mut kept = Vec::new();
    for raw in declarations(style) {
        let key = split(raw).map(|(key, _)| key).unwrap_or("");
        if key.eq_ignore_ascii_case(SHORTHAND) {
            if let Some(declaration) = parse_declarations(raw).first() {
                if (0..3).any(|index| !replaces(index)) && pending(declaration).is_some() {
                    kept.push(raw.trim().to_owned());
                } else if let Some(values) = expand(declaration) {
                    for (index, value) in values.into_iter().enumerate() {
                        if let Some(value) = value.filter(|_| !replaces(index)) {
                            kept.push(declaration_text(GRID_TEMPLATE_LONGHANDS[index], &value, declaration.important));
                        }
                    }
                }
            }
        } else if !longhand_index(key).is_some_and(replaces) {
            kept.push(raw.trim().to_owned());
        }
    }
    for (name, value) in GRID_TEMPLATE_LONGHANDS.into_iter().zip(incoming) {
        if let Some(value) = value {
            kept.push(declaration_text(name, &value, important));
        }
    }
    if let Some(value) = incoming_pending {
        kept.push(declaration_text(SHORTHAND, &value, important));
    }
    Some(kept.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_with_a_variable_keeps_its_specified_shorthand() {
        let style = write("color: red", "grid-template", "var(--tracks)", false).unwrap();
        assert_eq!(read(&style, "grid-template"), Some(("var(--tracks)".into(), false)));
        assert_eq!(read(&style, "grid-template-rows"), Some((String::new(), false)));
        let changed = write(&style, "grid-template-rows", "25px", false).unwrap();
        assert_eq!(read(&changed, "grid-template"), None);
        assert_eq!(read(&changed, "grid-template-rows"), Some(("25px".into(), false)));
        assert_eq!(write(&changed, "grid-template", "", false).unwrap(), "color: red");
    }

    #[test]
    fn template_longhand_edits_keep_the_other_values_and_priorities() {
        let style = "color: red; grid-template: \"a\" / 30px !important; grid-template-columns: 90px";
        assert_eq!(read(style, "grid-template"), Some(("\"a\" / 30px".into(), true)));
        let edited = write(style, "grid-template-columns", "40px", false).unwrap();
        assert_eq!(read(&edited, "grid-template-rows"), Some(("auto".into(), true)));
        assert_eq!(read(&edited, "grid-template-columns"), Some(("40px".into(), false)));
        assert_eq!(read(&edited, "grid-template"), None);
        assert!(edited.contains("color: red"));
        assert!(write(&edited, "grid-template", "\"a\" / repeat(2, 30px)", false).is_none());

        let removed = write(&edited, "grid-template", "", false).unwrap();
        assert_eq!(removed, "color: red");
    }
}
