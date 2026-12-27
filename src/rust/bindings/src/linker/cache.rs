//! Owner-independent cache of validated plans, keyed by archive and Realm.
use crate::{Plan, linker};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};
pub(crate) fn load(bytes: &[u8]) -> Result<Arc<Plan>> {
    load_realm(bytes, linker::Realm::Window)
}

pub(crate) fn load_realm(bytes: &[u8], target: linker::Realm) -> Result<Arc<Plan>> {
    type Cache = HashMap<([u8; 32], linker::Realm), Arc<Plan>>;
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    ensure!(bytes.len() <= 64 * 1024 * 1024, "oversize IDL archive");
    let key = (Sha256::digest(bytes).into(), target);
    let cache = CACHE.get_or_init(Default::default);
    let lock = || cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(plan) = lock().get(&key).cloned() {
        return Ok(plan);
    }
    let pkg = pyv8c_idl::IdlPackage::from_bytes(bytes)?;
    let built = Arc::new(linker::link(&pkg, target)?);
    let mut cache = lock();
    if let Some(plan) = cache.get(&key) {
        return Ok(plan.clone());
    }
    // Keep a small bounded set so independently-created hosts share their
    // checked plan without retaining arbitrary user archives forever.
    if cache.len() < 16 {
        cache.insert(key, built.clone());
    }
    Ok(built)
}
