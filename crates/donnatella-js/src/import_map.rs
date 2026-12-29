//! Normalization, merging, and URL resolution for inline import maps.

use std::collections::{BTreeMap, HashSet};

use boa_engine::{JsNativeError, JsResult};
use serde_json::{Map, Value};
use url::Url;

type SpecifierMap = BTreeMap<String, Option<Url>>;

#[derive(Default)]
struct ImportMap {
    imports: SpecifierMap,
    scopes: BTreeMap<String, SpecifierMap>,
}

#[derive(Default)]
pub(crate) struct ImportMaps {
    map: ImportMap,
    resolved: HashSet<Specifier>,
}

#[derive(PartialEq, Eq, Hash)]
struct Specifier {
    base: Option<String>,
    name: String,
    can_match_prefix: bool,
}

impl ImportMap {
    fn parse(text: &str, base: Option<&Url>) -> JsResult<Self> {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| JsNativeError::syntax().with_message(error.to_string()))?;
        let object = value.as_object()
            .ok_or_else(|| JsNativeError::typ().with_message("An import map must be a JSON object"))?;
        let object_member = |name: &str| {
            object.get(name).map(|value| value.as_object().ok_or_else(|| {
                JsNativeError::typ().with_message(format!("The import map {name} member must be an object"))
            })).transpose()
        };
        let imports = object_member("imports")?.map_or_else(SpecifierMap::new, |entries| {
            normalize_specifiers(entries, base)
        });
        let mut scopes = BTreeMap::new();
        if let Some(entries) = object_member("scopes")? {
            for (scope, value) in entries {
                let map = value.as_object().ok_or_else(|| {
                    JsNativeError::typ().with_message("An import map scope must be an object")
                })?;
                if let Ok(scope_url) = Url::options().base_url(base).parse(scope) {
                    scopes.insert(scope_url.into(), normalize_specifiers(map, base));
                }
            }
        }
        object_member("integrity")?;
        Ok(Self { imports, scopes })
    }
}

fn normalize_specifiers(entries: &Map<String, Value>, base: Option<&Url>) -> SpecifierMap {
    entries.iter().filter(|(key, _)| !key.is_empty()).map(|(key, value)| {
        let address = value.as_str().and_then(|address| url_like(address, base))
            .filter(|url| !key.ends_with('/') || url.as_str().ends_with('/'));
        let normalized = url_like(key, base).map_or_else(|| key.clone(), String::from);
        (normalized, address)
    }).collect()
}

fn url_like(specifier: &str, base: Option<&Url>) -> Option<Url> {
    if specifier.starts_with('/') || specifier.starts_with("./") || specifier.starts_with("../") {
        Url::options().base_url(base).parse(specifier).ok()
    } else {
        Url::parse(specifier).ok()
    }
}

fn scope_matches(scope: &str, base: &str) -> bool {
    scope == base || scope.ends_with('/') && base.starts_with(scope)
}

impl Specifier {
    fn matches(&self, key: &str) -> bool {
        self.name == key
            || self.can_match_prefix && key.ends_with('/') && self.name.starts_with(key)
    }

    fn resolve_in(&self, map: &SpecifierMap) -> JsResult<Option<Url>> {
        // Reverse key order visits the longest of any matching prefixes first.
        let Some((key, target)) = map.iter().rev().find(|(key, _)| self.matches(key)) else {
            return Ok(None);
        };
        let blocked = || JsNativeError::typ().with_message(format!("Import map blocked {:?}", self.name));
        let target = target.as_ref().ok_or_else(blocked)?;
        if key == &self.name {
            return Ok(Some(target.clone()));
        }
        let url = target.join(&self.name[key.len()..]).map_err(|_| blocked())?;
        if !url.as_str().starts_with(target.as_str()) {
            return Err(blocked().into());
        }
        Ok(Some(url))
    }
}

impl ImportMaps {
    pub(crate) fn register(&mut self, text: &str, base: Option<&Url>) -> JsResult<()> {
        let ImportMap { imports, scopes } = ImportMap::parse(text, base)?;
        for (key, target) in imports {
            if !self.resolved.iter().any(|record| record.matches(&key)) {
                self.map.imports.entry(key).or_insert(target);
            }
        }
        for (scope, entries) in scopes {
            let scope_imports = self.map.scopes.entry(scope.clone()).or_default();
            for (key, target) in entries {
                if !self.resolved.iter().any(|record| {
                    record.base.as_deref().is_some_and(|base| scope_matches(&scope, base))
                        && record.matches(&key)
                }) {
                    scope_imports.entry(key).or_insert(target);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn resolve(&mut self, specifier: &str, base: Option<&Url>) -> JsResult<Url> {
        let as_url = url_like(specifier, base);
        let record = Specifier {
            base: base.map(|url| url.as_str().to_owned()),
            name: as_url.as_ref().map_or(specifier, Url::as_str).to_owned(),
            can_match_prefix: as_url.as_ref().is_none_or(|url| {
                matches!(url.scheme(), "ftp" | "file" | "http" | "https" | "ws" | "wss")
            }),
        };
        let result = self.resolve_mapping(&record)?.or(as_url).ok_or_else(|| {
            JsNativeError::typ().with_message(format!("Cannot resolve module specifier {specifier:?}"))
        })?;
        self.resolved.insert(record);
        Ok(result)
    }

    fn resolve_mapping(&self, record: &Specifier) -> JsResult<Option<Url>> {
        if let Some(base) = record.base.as_deref() {
            for (scope, map) in self.map.scopes.iter().rev() {
                if scope_matches(scope, base) {
                    if let Some(url) = record.resolve_in(map)? {
                        return Ok(Some(url));
                    }
                }
            }
        }
        record.resolve_in(&self.map.imports)
    }
}
