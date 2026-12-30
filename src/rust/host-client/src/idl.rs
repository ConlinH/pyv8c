//! Browser-local immutable IDL input. Native linking and cached plans remain
//! in the single engine DLL used by every page.
use crate::engine::{self, Sink};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    sync::{Arc, OnceLock},
};

pub struct Member {
    pub interface: String,
    pub key: String,
    pub action: String,
}
impl Member {
    fn name(&self) -> (&str, &str, &str) {
        (&self.interface, &self.key, &self.action)
    }
}
type Class = (String, bool, bool, Vec<u32>);
type Catalog = (String, Vec<(u32, String, String, String)>, Vec<Class>);
pub struct Idl {
    version: String,
    bytes: Arc<[u8]>,
    members: BTreeMap<u32, Member>,
    by_name: OnceLock<Vec<u32>>,
    classes: BTreeMap<String, (bool, bool, Vec<u32>)>,
}
unsafe extern "C" fn collect(data: *mut c_void, p: *const u8, len: usize) {
    if len == 0 {
        return;
    }
    let out = unsafe { &mut *data.cast::<String>() };
    let value = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(p, len) });
    out.push_str(&value);
}
impl Idl {
    pub fn load(bytes: Arc<[u8]>) -> Result<Self, String> {
        let mut catalog = String::new();
        let status = unsafe {
            engine::nr_engine_catalog_idl(
                bytes.as_ptr(),
                bytes.len(),
                collect as Sink,
                std::ptr::from_mut(&mut catalog).cast(),
            )
        };
        if status != 0 {
            return Err(if catalog.is_empty() {
                "Invalid IDL archive".into()
            } else {
                catalog
            });
        }
        let (version, rows, classes): Catalog =
            serde_json::from_str(&catalog).map_err(|e| e.to_string())?;
        let mut members = BTreeMap::new();
        for (id, interface, key, action) in rows {
            if members
                .insert(
                    id,
                    Member {
                        interface,
                        key,
                        action,
                    },
                )
                .is_some()
            {
                return Err("duplicate catalog slot".into());
            }
        }
        Ok(Self {
            version,
            bytes,
            members,
            by_name: OnceLock::new(),
            classes: classes
                .into_iter()
                .map(|(name, init, call, statics)| (name, (init, call, statics)))
                .collect(),
        })
    }
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn bytes(&self) -> Arc<[u8]> {
        self.bytes.clone()
    }
    pub fn members(&self) -> &BTreeMap<u32, Member> {
        &self.members
    }
    pub fn class_info(&self, name: &str) -> Result<(bool, bool), String> {
        self.classes
            .get(name)
            .map(|(init, call, _)| (*init, *call))
            .ok_or_else(|| format!("Unknown IDL interface: {name}"))
    }
    pub fn check_override(&self, name: &str, key: &str, kind: &str) -> Result<(), String> {
        let Some(action) = kind.strip_prefix("class_") else {
            return self.member(name, key, kind).map(|_| ());
        };
        let (init, call) = self.class_info(name)?;
        if (action == "init" && init && key == "__init__")
            || (action == "call" && call && key == "__call__")
        {
            return Ok(());
        }
        let id = self.member(
            name,
            key,
            if action == "static" { "method" } else { action },
        )?;
        if matches!(action, "static" | "method")
            && self.classes[name].2.contains(&id) != (action == "static")
        {
            return Err(format!("Wrong static/instance method: {name}.{key}"));
        }
        Ok(())
    }
    pub fn member(&self, interface: &str, key: &str, kind: &str) -> Result<u32, String> {
        // Most browsers have no overrides. Index names only on first lookup.
        let ids = self.by_name.get_or_init(|| {
            let mut rows: Vec<_> = self.members.iter().collect();
            rows.sort_unstable_by_key(|(_, m)| m.name());
            rows.into_iter().map(|(&id, _)| id).collect()
        });
        let target = (interface, key, kind);
        let index = ids.partition_point(|id| self.members[id].name() < target);
        let matches = |id: &&u32| self.members[*id].name() == target;
        let Some(&slot) = ids.get(index).filter(matches) else {
            return Err(format!("unknown or protected {kind}: {interface}.{key}"));
        };
        if ids.get(index + 1).filter(matches).is_some() {
            return Err(format!("ambiguous {kind}: {interface}.{key}"));
        }
        Ok(slot)
    }
}
