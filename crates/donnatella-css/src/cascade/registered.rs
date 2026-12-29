//! `@property` rules: a registered custom property has an initial value, and
//! may be one that children do not inherit.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::{CustomProperties, tokens_to_string};
use crate::values::{AtRuleBlock, Rule, Stylesheet};

struct Registration {
    initial: Option<String>,
    inherits: bool,
}

#[derive(Default)]
pub(super) struct Registry {
    properties: BTreeMap<String, Registration>,
    /// What an element starts from, by the address of its parent's map, which
    /// is kept alive with it.
    bases: HashMap<usize, (Arc<CustomProperties>, Arc<CustomProperties>)>,
}

impl Registry {
    pub(super) fn new<'a>(sheets: impl Iterator<Item = &'a Stylesheet>) -> Self {
        let mut registry = Self::default();
        for sheet in sheets {
            registry.collect(&sheet.rules);
        }
        registry
    }

    /// Later rules replace earlier ones. Conditions around a rule are ignored.
    fn collect(&mut self, rules: &[Rule]) {
        for rule in rules {
            let Rule::At(at) = rule else { continue };
            match &at.block {
                AtRuleBlock::Declarations(declarations) if at.name.eq_ignore_ascii_case("property") => {
                    let name = tokens_to_string(&at.prelude).trim().to_string();
                    let value = |wanted: &str| declarations.iter().rev()
                        .find(|declaration| declaration.name == wanted)
                        .map(|declaration| tokens_to_string(&declaration.value).trim().to_string());
                    let inherits = match value("inherits").as_deref() {
                        Some("true") => true,
                        Some("false") => false,
                        _ => continue,
                    };
                    if name.starts_with("--") {
                        let initial = value("initial-value");
                        self.properties.insert(name, Registration { initial, inherits });
                    }
                }
                AtRuleBlock::Rules(children) => self.collect(children),
                _ => {}
            }
        }
    }

    /// The custom properties an element has before its own declarations.
    pub(super) fn base(&mut self, parent: Arc<CustomProperties>) -> Arc<CustomProperties> {
        if self.properties.is_empty() {
            return parent;
        }
        let key = Arc::as_ptr(&parent) as usize;
        if let Some((_, base)) = self.bases.get(&key) {
            return base.clone();
        }
        let differs = self.properties.iter().any(|(name, property)| match parent.get(name) {
            None => property.initial.is_some(),
            Some(value) => !property.inherits && property.initial.as_ref() != Some(value),
        });
        let base = if differs {
            let mut map = (*parent).clone();
            for (name, property) in &self.properties {
                if property.inherits && map.contains_key(name) {
                    continue;
                }
                match &property.initial {
                    Some(initial) => map.insert(name.clone(), initial.clone()),
                    None => map.remove(name),
                };
            }
            Arc::new(map)
        } else {
            parent.clone()
        };
        self.bases.insert(key, (parent, base.clone()));
        base
    }
}
