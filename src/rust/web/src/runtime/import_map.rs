//! WHATWG HTML Import Maps parsing, merging (multiple import maps), and specifier resolution.
use serde_json::Value;
use std::collections::HashSet;
pub use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportMapError {
    Syntax(String),
    Type(String),
}

type SpecifierMap = Vec<(String, Option<Url>)>;

#[derive(Default, Debug, Clone)]
pub struct ImportMap {
    imports: SpecifierMap,
    scopes: Vec<(String, SpecifierMap)>,
    resolved_module_set: HashSet<(String, String)>,
}

fn cmp_code_units_desc(a: &str, b: &str) -> std::cmp::Ordering {
    b.encode_utf16().cmp(a.encode_utf16())
}

fn resolve_url_like(specifier: &str, base_url: &Url) -> Option<Url> {
    if specifier.starts_with('/') || specifier.starts_with("./") || specifier.starts_with("../") {
        base_url.join(specifier).ok()
    } else {
        Url::parse(specifier).ok()
    }
}

fn normalize_specifier_map(
    object: &serde_json::Map<String, Value>,
    base_url: &Url,
) -> SpecifierMap {
    let mut entries = Vec::with_capacity(object.len());
    for (specifier_key, value) in object {
        if specifier_key.is_empty() {
            continue;
        }
        let normalized_key = resolve_url_like(specifier_key, base_url)
            .map_or_else(|| specifier_key.clone(), String::from);
        let Some(raw_target) = value.as_str() else {
            entries.push((normalized_key, None));
            continue;
        };
        let Some(address) = resolve_url_like(raw_target, base_url) else {
            entries.push((normalized_key, None));
            continue;
        };
        if normalized_key.ends_with('/') && !address.as_str().ends_with('/') {
            entries.push((normalized_key, None));
            continue;
        }
        entries.push((normalized_key, Some(address)));
    }
    entries.sort_by(|a, b| cmp_code_units_desc(&a.0, &b.0));
    entries.dedup_by(|later, earlier| later.0 == earlier.0);
    entries
}

fn scope_matches(scope_prefix: &str, base_url: &str) -> bool {
    scope_prefix == base_url || (scope_prefix.ends_with('/') && base_url.starts_with(scope_prefix))
}

fn key_matches(key: &str, normalized_specifier: &str) -> bool {
    key == normalized_specifier || (key.ends_with('/') && normalized_specifier.starts_with(key))
}

fn match_specifier_map(
    normalized_specifier: &str,
    original_specifier: &str,
    map: &[(String, Option<Url>)],
) -> Option<Result<Url, String>> {
    for (specifier_key, maybe_address) in map {
        if specifier_key == normalized_specifier {
            return Some(match maybe_address {
                Some(addr) => Ok(addr.clone()),
                None => Err(format!(
                    "Failed to resolve module specifier \"{original_specifier}\". The specifier was blocked by a null entry in the import map."
                )),
            });
        }
        if specifier_key.ends_with('/') && normalized_specifier.starts_with(specifier_key.as_str())
        {
            let Some(addr) = maybe_address else {
                return Some(Err(format!(
                    "Failed to resolve module specifier \"{original_specifier}\". The specifier was blocked by a null entry in the import map."
                )));
            };
            let after_prefix = &normalized_specifier[specifier_key.len()..];
            let Ok(url) = addr.join(after_prefix) else {
                return Some(Err(format!(
                    "Failed to resolve module specifier \"{original_specifier}\"."
                )));
            };
            if !url.as_str().starts_with(addr.as_str()) {
                return Some(Err(format!(
                    "Failed to resolve module specifier \"{original_specifier}\". Resolution backtracked above its prefix."
                )));
            }
            return Some(Ok(url));
        }
    }
    None
}

impl ImportMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse and merge an import map JSON document per WHATWG HTML (multiple import maps).
    pub fn parse_and_merge(&mut self, input: &str, base_url: &Url) -> Result<(), ImportMapError> {
        let parsed: Value = serde_json::from_str(input)
            .map_err(|err| ImportMapError::Syntax(format!("Failed to parse import map: {err}")))?;
        let Some(root) = parsed.as_object() else {
            return Err(ImportMapError::Type(
                "Import map JSON must be an object.".into(),
            ));
        };
        let new_imports = match root.get("imports") {
            None => Vec::new(),
            Some(Value::Object(map)) => normalize_specifier_map(map, base_url),
            Some(_) => {
                return Err(ImportMapError::Type(
                    "The value of the \"imports\" top-level key needs to be a JSON object.".into(),
                ));
            }
        };
        let mut new_scopes = Vec::new();
        match root.get("scopes") {
            None => {}
            Some(Value::Object(scopes_obj)) => {
                for (scope_prefix, scope_value) in scopes_obj {
                    let Some(scope_map) = scope_value.as_object() else {
                        return Err(ImportMapError::Type(
                            "The value of each entry in \"scopes\" needs to be a JSON object."
                                .into(),
                        ));
                    };
                    let Ok(scope_url) = base_url.join(scope_prefix) else {
                        continue;
                    };
                    new_scopes.push((
                        String::from(scope_url),
                        normalize_specifier_map(scope_map, base_url),
                    ));
                }
            }
            Some(_) => {
                return Err(ImportMapError::Type(
                    "The value of the \"scopes\" top-level key needs to be a JSON object.".into(),
                ));
            }
        }
        new_scopes.sort_by(|a, b| cmp_code_units_desc(&a.0, &b.0));

        // Merge top-level imports: existing rules win, and rules impacting already-resolved
        // specifiers are ignored.
        for (key, value) in new_imports {
            if self.imports.iter().any(|(existing, _)| existing == &key) {
                continue;
            }
            let impacts_resolved = self
                .resolved_module_set
                .iter()
                .any(|(_, normalized)| key_matches(&key, normalized));
            if impacts_resolved {
                continue;
            }
            self.imports.push((key, value));
        }
        self.imports.sort_by(|a, b| cmp_code_units_desc(&a.0, &b.0));

        // Merge scopes.
        for (scope_prefix, rules) in new_scopes {
            if let Some((_, existing_rules)) = self
                .scopes
                .iter_mut()
                .find(|(existing, _)| existing == &scope_prefix)
            {
                for (key, value) in rules {
                    if existing_rules.iter().any(|(existing, _)| existing == &key) {
                        continue;
                    }
                    let impacts_resolved = self.resolved_module_set.iter().any(|(base, norm)| {
                        scope_matches(&scope_prefix, base) && key_matches(&key, norm)
                    });
                    if impacts_resolved {
                        continue;
                    }
                    existing_rules.push((key, value));
                }
                existing_rules.sort_by(|a, b| cmp_code_units_desc(&a.0, &b.0));
            } else {
                let filtered: SpecifierMap = rules
                    .into_iter()
                    .filter(|(key, _)| {
                        !self.resolved_module_set.iter().any(|(base, norm)| {
                            scope_matches(&scope_prefix, base) && key_matches(key, norm)
                        })
                    })
                    .collect();
                self.scopes.push((scope_prefix, filtered));
            }
        }
        self.scopes.sort_by(|a, b| cmp_code_units_desc(&a.0, &b.0));
        Ok(())
    }

    /// Resolve a module specifier relative to `base_url`. When `record_resolved` is true,
    /// successful resolutions are recorded to protect against retroactive import map overrides.
    pub fn resolve(
        &mut self,
        specifier: &str,
        base_url: &Url,
        record_resolved: bool,
    ) -> Result<Url, String> {
        let base_str = base_url.as_str();
        let as_url = resolve_url_like(specifier, base_url);
        let normalized = as_url.as_ref().map_or(specifier, Url::as_str);

        let result = 'lookup: {
            for (scope_prefix, scope_map) in &self.scopes {
                if scope_matches(scope_prefix, base_str)
                    && let Some(resolved) = match_specifier_map(normalized, specifier, scope_map)
                {
                    break 'lookup resolved;
                }
            }
            if let Some(resolved) = match_specifier_map(normalized, specifier, &self.imports) {
                break 'lookup resolved;
            }
            match &as_url {
                Some(url) => Ok(url.clone()),
                None => Err(format!(
                    "Failed to resolve module specifier \"{specifier}\". Relative references must start with either \"/\", \"./\", or \"../\"."
                )),
            }
        };

        if result.is_ok() && record_resolved {
            self.resolved_module_set
                .insert((base_str.to_owned(), normalized.to_owned()));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn resolves_bare_prefix_longest_and_url_like_specifiers() {
        let base = url("https://example.test/app/index.html");
        let mut map = ImportMap::new();
        map.parse_and_merge(
            r#"{
                "imports": {
                    "pkg": "./lib/pkg/index.js",
                    "pkg/": "./lib/pkg/",
                    "pkg/special/": "./lib/special/",
                    "blocked": null,
                    "bad-slash/": "./lib/no-trailing-slash",
                    "https://cdn.example/a.js": "./local/a.js"
                }
            }"#,
            &base,
        )
        .unwrap();

        assert_eq!(
            map.resolve("pkg", &base, false).unwrap().as_str(),
            "https://example.test/app/lib/pkg/index.js"
        );
        assert_eq!(
            map.resolve("pkg/sub.js", &base, false).unwrap().as_str(),
            "https://example.test/app/lib/pkg/sub.js"
        );
        assert_eq!(
            map.resolve("pkg/special/x.js", &base, false)
                .unwrap()
                .as_str(),
            "https://example.test/app/lib/special/x.js"
        );
        assert!(map.resolve("pkg/../escape.js", &base, false).is_err());
        assert!(map.resolve("blocked", &base, false).is_err());
        assert!(map.resolve("bad-slash/a.js", &base, false).is_err());
        assert_eq!(
            map.resolve("https://cdn.example/a.js", &base, false)
                .unwrap()
                .as_str(),
            "https://example.test/app/local/a.js"
        );
        assert_eq!(
            map.resolve("./rel.js", &base, false).unwrap().as_str(),
            "https://example.test/app/rel.js"
        );
        assert_eq!(
            map.resolve("../up.js", &base, false).unwrap().as_str(),
            "https://example.test/up.js"
        );
        assert_eq!(
            map.resolve("/abs.js", &base, false).unwrap().as_str(),
            "https://example.test/abs.js"
        );
        assert_eq!(
            map.resolve("data:text/javascript,export default 1;", &base, false)
                .unwrap()
                .as_str(),
            "data:text/javascript,export default 1;"
        );
        assert!(map.resolve("unmapped", &base, false).is_err());
    }

    #[test]
    fn scopes_override_by_specificity_and_fall_through() {
        let doc = url("https://example.test/index.html");
        let a_file = url("https://example.test/a/main.js");
        let a_sub = url("https://example.test/a/sub/main.js");
        let mut map = ImportMap::new();
        map.parse_and_merge(
            r#"{
                "imports": { "x": "/top/x.js", "y": "/top/y.js" },
                "scopes": {
                    "/a/": { "x": "/a/x.js" },
                    "/a/sub/": { "x": "/sub/x.js" },
                    "/a/main.js": { "x": "/exact/x.js" }
                }
            }"#,
            &doc,
        )
        .unwrap();

        assert_eq!(
            map.resolve("x", &doc, false).unwrap().as_str(),
            "https://example.test/top/x.js"
        );
        assert_eq!(
            map.resolve("x", &a_file, false).unwrap().as_str(),
            "https://example.test/exact/x.js"
        );
        assert_eq!(
            map.resolve("y", &a_file, false).unwrap().as_str(),
            "https://example.test/top/y.js"
        );
        assert_eq!(
            map.resolve("x", &a_sub, false).unwrap().as_str(),
            "https://example.test/sub/x.js"
        );
    }

    #[test]
    fn multiple_import_maps_merge_and_protect_resolved_modules() {
        let base = url("https://example.test/index.html");
        let mut map = ImportMap::new();
        map.parse_and_merge(r#"{"imports":{"first":"/1.js"}}"#, &base)
            .unwrap();
        // Resolve "late" before it is mapped so merging later cannot override it.
        assert!(map.resolve("./late.js", &base, true).is_ok());
        map.parse_and_merge(
            r#"{
                "imports": {
                    "first": "/override.js",
                    "second": "/2.js",
                    "./late.js": "/hijack.js"
                }
            }"#,
            &base,
        )
        .unwrap();
        assert_eq!(
            map.resolve("first", &base, false).unwrap().as_str(),
            "https://example.test/1.js"
        );
        assert_eq!(
            map.resolve("second", &base, false).unwrap().as_str(),
            "https://example.test/2.js"
        );
        assert_eq!(
            map.resolve("./late.js", &base, false).unwrap().as_str(),
            "https://example.test/late.js"
        );
    }

    #[test]
    fn invalid_json_and_shape_return_typed_errors() {
        let base = url("https://example.test/");
        let mut map = ImportMap::new();
        assert!(matches!(
            map.parse_and_merge("{bad", &base),
            Err(ImportMapError::Syntax(_))
        ));
        assert!(matches!(
            map.parse_and_merge("[]", &base),
            Err(ImportMapError::Type(_))
        ));
        assert!(matches!(
            map.parse_and_merge(r#"{"imports":[]}"#, &base),
            Err(ImportMapError::Type(_))
        ));
        assert!(matches!(
            map.parse_and_merge(r#"{"scopes":{"/a/":123}}"#, &base),
            Err(ImportMapError::Type(_))
        ));
    }
}
