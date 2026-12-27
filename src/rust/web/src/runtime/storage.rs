//! A namespace lives as long as its Profile (local) or top-level page (session).
//! Retiring a document revokes its wrappers without clearing a shared area.
use crate::object::Object;
use indexmap::IndexMap;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
};

/// Chromium's nominal per-origin quota in UTF-16 bytes.
pub const QUOTA: usize = 10 * 1024 * 1024;

pub type OriginEntries = Vec<(Vec<u16>, Vec<u16>)>;
pub type NamespaceSnapshot = Vec<(String, OriginEntries)>;

#[derive(Default)]
pub struct Namespace(Mutex<HashMap<String, Arc<Mutex<Area>>>>);

pub struct Storage(Option<Arc<Mutex<Area>>>);

#[derive(Default)]
pub struct Area {
    entries: IndexMap<Vec<u16>, Vec<u16>>,
    bytes: usize,
}

impl Namespace {
    pub fn open(&self, origin: &str) -> Object {
        let mut areas = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let storage = areas.entry(origin.to_owned()).or_default().clone();
        Object::new("Storage", None, Storage(Some(storage)))
    }
    pub fn usage(&self, origin: &str) -> usize {
        let areas = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(area) = areas.get(origin) else {
            return 0;
        };
        area.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }
    pub fn export_snapshot(&self) -> NamespaceSnapshot {
        let mut pairs: Vec<_> = {
            let areas = self.0.lock().unwrap_or_else(|e| e.into_inner());
            areas
                .iter()
                .map(|(origin, area)| (origin.clone(), area.clone()))
                .collect()
        };
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out = Vec::new();
        for (origin, area) in pairs {
            let area = area.lock().unwrap_or_else(|e| e.into_inner());
            if area.entries.is_empty() {
                continue;
            }
            let entries = area
                .entries
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            out.push((origin, entries));
        }
        out
    }
    pub fn load_snapshot(&self, snapshot: NamespaceSnapshot) {
        for (origin, entries) in snapshot {
            let area = {
                let mut areas = self.0.lock().unwrap_or_else(|e| e.into_inner());
                areas.entry(origin).or_default().clone()
            };
            let mut guard = area.lock().unwrap_or_else(|e| e.into_inner());
            guard.clear();
            for (k, v) in entries {
                let _ = guard.set(&k, &v);
            }
        }
    }
}

impl Storage {
    pub fn revoke(object: &mut Object) {
        if let Some(storage) = object.data.downcast_mut::<Self>() {
            storage.0 = None;
        }
    }
    pub fn revoked(object: &Object) -> bool {
        object
            .data
            .downcast_ref::<Self>()
            .is_some_and(|s| s.0.is_none())
    }
    pub fn area(object: &Object) -> Option<MutexGuard<'_, Area>> {
        let store = object.data.downcast_ref::<Self>()?;
        Some(store.0.as_ref()?.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl Area {
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &[u16]> {
        self.entries.keys().map(Vec::as_slice)
    }
    pub fn get(&self, key: &[u16]) -> Option<&[u16]> {
        self.entries.get(key).map(Vec::as_slice)
    }
    /// Quota check and commit are a single operation under the area's lock.
    pub fn set(&mut self, key: &[u16], value: &[u16]) -> bool {
        let before = self.get(key).map_or(0, |v| key.len() + v.len());
        let next = self.bytes - 2 * before + 2 * (key.len() + value.len());
        if next > QUOTA {
            return false;
        }
        self.bytes = next;
        self.entries.insert(key.to_vec(), value.to_vec());
        true
    }
    pub fn remove(&mut self, key: &[u16]) {
        if let Some(value) = self.entries.swap_remove(key) {
            self.bytes -= 2 * (key.len() + value.len());
        }
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_roundtrip_preserves_lone_surrogates_and_enforces_quota() {
        let src = Namespace::default();
        let origin = "https://example.test";
        let obj = src.open(origin);
        {
            let mut area = Storage::area(&obj).unwrap();
            assert!(area.set(&[0xD83D, b'k' as u16], &[b'v' as u16, 0xDC00]));
            assert!(area.set(&[b'a' as u16], &[b'1' as u16]));
        }
        let empty = src.open("https://empty.test");
        drop(Storage::area(&empty).unwrap());

        let snap = src.export_snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].0, origin);
        assert_eq!(snap[0].1.len(), 2);

        let dst = Namespace::default();
        dst.load_snapshot(snap);
        let dst_obj = dst.open(origin);
        let area = Storage::area(&dst_obj).unwrap();
        assert_eq!(
            area.get(&[0xD83D, b'k' as u16]),
            Some(&[b'v' as u16, 0xDC00][..])
        );
        assert_eq!(area.get(&[b'a' as u16]), Some(&[b'1' as u16][..]));
        drop(area);

        // Oversized entry is skipped without exceeding QUOTA.
        let huge = vec![b'x' as u16; QUOTA / 2 + 10];
        let over = Namespace::default();
        over.load_snapshot(vec![(origin.into(), vec![(vec![b'k' as u16], huge)])]);
        assert_eq!(over.usage(origin), 0);
    }
}
