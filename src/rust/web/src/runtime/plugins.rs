//! Ordered metadata for the legacy plugin collections. The immutable environment
//! owns the strings. The flat MIME index only stores positions in that snapshot.
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plugin<'a> {
    name: &'a str,
    #[serde(default, rename = "filename")]
    _filename: &'a str,
    #[serde(default, rename = "description")]
    _description: &'a str,
    #[serde(default, borrow)]
    mime_types: Vec<Mime<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mime<'a> {
    r#type: &'a str,
    #[serde(default, rename = "description")]
    _description: &'a str,
    #[serde(default, rename = "suffixes")]
    _suffixes: &'a str,
}

#[derive(Debug)]
pub(super) struct Catalog {
    types: Vec<(usize, usize)>,
    pdf: bool,
}

impl Catalog {
    pub(super) fn parse(value: &Value) -> Result<Self> {
        let plugins = Vec::<Plugin>::deserialize(value)
            .map_err(|e| anyhow::anyhow!("invalid navigator.plugins: {e}"))?;
        let mut names = HashSet::new();
        let mut unique = HashSet::new();
        let mut types = Vec::new();
        for (p, plugin) in plugins.into_iter().enumerate() {
            ensure!(
                !plugin.name.is_empty() && names.insert(plugin.name),
                "empty or duplicate navigator.plugins[{p}].name"
            );
            let mut local = HashSet::new();
            for (m, mime) in plugin.mime_types.into_iter().enumerate() {
                let name = mime.r#type;
                ensure!(
                    !name.is_empty() && local.insert(name),
                    "empty or duplicate navigator.plugins[{p}].mime_types[{m}].type"
                );
                if unique.insert(name) {
                    types.push((p, m));
                }
            }
        }
        Ok(Self {
            types,
            pdf: unique
                .iter()
                .any(|name| name.eq_ignore_ascii_case("application/pdf")),
        })
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Entry {
    Plugins,
    MimeTypes,
    Plugin(usize),
    Mime(usize, usize),
}

#[derive(Clone, Copy)]
pub struct Plugins<'a> {
    pub(super) values: &'a [Value],
    pub(super) catalog: &'a Catalog,
}

impl<'a> Plugins<'a> {
    pub fn pdf_enabled(self) -> bool {
        self.catalog.pdf
    }
    pub fn len(self, list: Entry) -> usize {
        match list {
            Entry::Plugins => self.values.len(),
            Entry::MimeTypes => self.catalog.types.len(),
            Entry::Plugin(i) => self.values[i]["mime_types"].as_array().map_or(0, Vec::len),
            Entry::Mime(..) => 0,
        }
    }
    pub fn item(self, list: Entry, index: usize) -> Option<Entry> {
        if index >= self.len(list) {
            return None;
        }
        Some(match list {
            Entry::Plugins => Entry::Plugin(index),
            Entry::MimeTypes => {
                let (p, m) = self.catalog.types[index];
                Entry::Mime(p, m)
            }
            Entry::Plugin(p) => Entry::Mime(p, index),
            Entry::Mime(..) => return None,
        })
    }
    pub fn field(self, item: Entry, key: &str) -> &'a str {
        let data = match item {
            Entry::Plugin(i) => &self.values[i],
            Entry::Mime(p, m) => &self.values[p]["mime_types"][m],
            _ => return "",
        };
        data[key].as_str().unwrap_or_default()
    }
    pub fn names(self, list: Entry) -> impl ExactSizeIterator<Item = &'a str> {
        let key = if list == Entry::Plugins {
            "name"
        } else {
            "type"
        };
        (0..self.len(list)).map(move |i| self.field(self.item(list, i).unwrap(), key))
    }
}
