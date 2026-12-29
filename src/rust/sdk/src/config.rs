//! The public Host ABI owns its inputs. The engine remains the sole owner of
//! the immutable linked plan shared by the SDK and every execution owner.
use crate::{INVALID, Reply, call};
use anyhow::{Context, Result, ensure};
use pyv8c_core::Environment;
use pyv8c_host_client::{Idl, Member, Override};
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    ffi::{CStr, CString, c_char, c_void},
    io::Read,
    ptr,
    sync::Arc,
};

const MAX_INPUT: usize = 1024 * 1024;
type Sink = unsafe extern "C" fn(*mut c_void, u32, *const c_char, *const c_char);
type Callback = unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut CallbackResult) -> i32;

#[derive(Default)]
#[repr(C)]
struct CallbackResult {
    data: *const u8,
    len: usize,
    release: Option<unsafe extern "C" fn(*const u8, usize)>,
}
impl Drop for CallbackResult {
    fn drop(&mut self) {
        if !self.data.is_null()
            && let Some(release) = self.release
        {
            unsafe { release(self.data, self.len) };
        }
    }
}

#[repr(C)]
pub struct Entry {
    json: *const c_char,
    frame_json: *const c_char,
    callback: Option<Callback>,
    data: *mut c_void,
    id: u32,
}
const _: () = assert!(
    size_of::<Entry>() == 40
        && std::mem::offset_of!(Entry, id) == 32
        && size_of::<CallbackResult>() == 24
);

// The caller retains callback and user data until page close. The returned
// bytes belong to the producer, including on failure or invalid UTF-8.
fn invoke(callback: Callback, user: usize, args: &str) -> Result<String, String> {
    let mut result = CallbackResult::default();
    let status = unsafe { callback(user as *mut c_void, args.as_ptr(), args.len(), &mut result) };
    if result.len > MAX_INPUT || (result.len > 0 && result.data.is_null()) {
        return Err("invalid extension result".into());
    }
    let text = if result.len == 0 {
        String::new()
    } else {
        let bytes = unsafe { std::slice::from_raw_parts(result.data, result.len) };
        std::str::from_utf8(bytes)
            .map_err(|e| e.to_string())?
            .to_owned()
    };
    if status == 0 { Ok(text) } else { Err(text) }
}

pub struct Config {
    pub bytes: Arc<[u8]>,
    idl: Idl,
    pub environment: Environment,
}

fn read(path: &str) -> Result<Vec<u8>> {
    const LIMIT: usize = 64 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= LIMIT, "configuration exceeds 64 MiB");
    Ok(bytes)
}

impl Config {
    fn load(path: &str, defaults: &str, patch: Option<&str>) -> Result<(Self, String)> {
        let bytes: Arc<[u8]> = read(path)?.into();
        let idl = Idl::load(bytes.clone()).map_err(anyhow::Error::msg)?;
        let version = idl.version().to_owned();
        let environment: Environment = serde_json::from_slice(&read(defaults)?)?;
        let environment = if let Some(json) = patch {
            environment.with_patch(json)?
        } else {
            environment
        };
        Ok((
            Self {
                bytes,
                idl,
                environment,
            },
            version,
        ))
    }
    fn member(&self, action: &str, name: &str) -> Result<u32> {
        let (owner, key) = name.split_once('.').context("expected Interface.member")?;
        self.idl
            .member(owner, key, action)
            .map_err(anyhow::Error::msg)
    }
    // Profile transport consumes only UA and Accept-Language. Non-network
    // settings are supplied per page as entries from this same linked IDL.
    pub fn network_environment(
        &self,
        ua: &str,
        accept_language: &str,
    ) -> Result<Environment, String> {
        let matches =
            |env: &Environment| env.user_agent() == ua && env.accept_language() == accept_language;
        if matches(&self.environment) {
            return Ok(self.environment.clone());
        }
        let tags = Self::parse_languages(accept_language)?;
        let environment = self
            .environment
            .with_patch(&json!({"navigator":{"user_agent":ua,"languages":tags}}).to_string())
            .map_err(|e| e.to_string())?;
        if environment.accept_language() != accept_language {
            return Err("unsupported Accept-Language".into());
        }
        Ok(environment)
    }

    fn parse_languages(accept_language: &str) -> Result<Value, String> {
        let mut tags = Vec::new();
        for entry in accept_language.split(',') {
            let mut fields = entry.trim().split(';');
            let tag = fields.next().unwrap_or_default().trim();
            if let Some(weight) = fields.next()
                && !weight
                    .trim()
                    .strip_prefix("q=")
                    .and_then(|q| q.parse::<f64>().ok())
                    .is_some_and(|q| (0.0..=1.0).contains(&q))
            {
                return Err("invalid language quality".into());
            }
            if fields.next().is_some() {
                return Err("invalid language list".into());
            }
            tags.push(tag);
        }
        Ok(json!(tags))
    }

    pub fn overrides(
        &self,
        entries: &[Entry],
        profile: &Environment,
    ) -> Result<(Vec<Override>, Environment), String> {
        self.convert(entries, profile)
            .map_err(|error| format!("{error:#}"))
    }
    fn convert(
        &self,
        entries: &[Entry],
        profile: &Environment,
    ) -> Result<(Vec<Override>, Environment)> {
        ensure!(
            entries.len() <= self.idl.members().len(),
            "too many overrides"
        );
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        let mut patch = json!({});
        for entry in entries {
            ensure!(seen.insert(entry.id), "duplicate extension");
            let member = self
                .idl
                .members()
                .get(&entry.id)
                .context("unknown extension")?;
            let Member {
                interface,
                key,
                action,
            } = member;
            ensure!(
                self.idl
                    .member(interface, key, action)
                    .map_err(anyhow::Error::msg)?
                    == entry.id,
                "invalid extension id"
            );
            ensure!(
                entry.frame_json.is_null(),
                "frame overrides are not supported"
            );
            let target = if let Some(callback) = entry.callback {
                ensure!(entry.json.is_null(), "callback and fixed value conflict");
                let data = entry.data as usize;
                Override::callback(
                    interface.clone(),
                    key.clone(),
                    action.clone(),
                    move |args| invoke(callback, data, args),
                )?
            } else {
                ensure!(action == "getter", "fixed value requires a getter");
                let raw = unsafe { text(entry.json)? };
                let value: Value = serde_json::from_str(raw)?;
                if let Some(slot) = Environment::override_slot(&mut patch, interface, key) {
                    *slot = value;
                    continue;
                }
                ensure!(
                    !value.is_array() && !value.is_object(),
                    "expected a scalar override"
                );
                Override::fixed(
                    interface.clone(),
                    key.clone(),
                    action.clone(),
                    raw.to_owned(),
                )?
            };
            result.push(target);
        }
        let effective = if patch.as_object().is_some_and(|v| v.is_empty()) {
            profile.clone()
        } else {
            profile.with_patch(&patch.to_string())?
        };
        Ok((result, effective))
    }
}

// Deserialize maps entry by entry: JSON-decoded duplicates must fail before
// any values reach the foreign sink, including differently escaped keys.
struct Fixed<'a>(&'a Config);
impl<'de> Visitor<'de> for Fixed<'_> {
    type Value = BTreeMap<u32, CString>;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a map of distinct member names")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        use serde::de::Error;
        let mut batch = BTreeMap::new();
        let mut environment = json!({});
        while let Some((name, value)) = map.next_entry::<String, Value>()? {
            let id = self.0.member("getter", &name).map_err(A::Error::custom)?;
            if batch.contains_key(&id) {
                return Err(A::Error::custom("duplicate member"));
            }
            let member = &self.0.idl.members()[&id];
            let json = CString::new(value.to_string()).map_err(A::Error::custom)?;
            if let Some(slot) =
                Environment::override_slot(&mut environment, &member.interface, &member.key)
            {
                *slot = value;
            } else if value.is_array() || value.is_object() {
                return Err(A::Error::custom("expected a scalar override"));
            }
            batch.insert(id, json);
        }
        self.0
            .environment
            .with_patch(&environment.to_string())
            .map_err(A::Error::custom)?;
        Ok(batch)
    }
}

unsafe fn text<'a>(input: *const c_char) -> Result<&'a str> {
    ensure!(!input.is_null(), "missing configuration input");
    let value = unsafe { CStr::from_ptr(input) }.to_str()?;
    ensure!(
        value.len() <= MAX_INPUT,
        "configuration input exceeds 1 MiB"
    );
    Ok(value)
}
fn respond(output: *mut Reply, f: impl FnOnce() -> Result<(u64, Vec<u8>)>) -> i32 {
    call(|| {
        let out = unsafe { output.as_mut() }.ok_or(INVALID)?;
        *out = match f() {
            Ok((object, data)) => Reply::new(0, object, data),
            Err(error) => Reply::new(INVALID, 0, format!("{error:#}").into_bytes()),
        };
        Ok(())
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_config_load(
    path: *const c_char,
    defaults: *const c_char,
    patch: *const c_char,
    config: *mut *mut Arc<Config>,
    out: *mut Reply,
) -> i32 {
    respond(out, || {
        ensure!(!config.is_null(), "missing config output");
        unsafe { config.write(ptr::null_mut()) };
        let patch = if patch.is_null() {
            None
        } else {
            Some(unsafe { text(patch)? })
        };
        let (value, version) =
            Config::load(unsafe { text(path)? }, unsafe { text(defaults)? }, patch)?;
        unsafe { config.write(Box::into_raw(Box::new(Arc::new(value)))) };
        Ok((0, version.into_bytes()))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_config_destroy(config: *mut Arc<Config>) {
    if !config.is_null() {
        drop(unsafe { Box::from_raw(config) })
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_config_member(
    config: Option<&Arc<Config>>,
    action: *const c_char,
    name: *const c_char,
    out: *mut Reply,
) -> i32 {
    respond(out, || {
        let config = config.context("missing config")?;
        let id = config.member(unsafe { text(action)? }, unsafe { text(name)? })?;
        Ok((id.into(), Vec::new()))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_config_fixed(
    config: Option<&Arc<Config>>,
    payload: *const c_char,
    data: *mut c_void,
    emit: Option<Sink>,
    out: *mut Reply,
) -> i32 {
    respond(out, || {
        let config = config.context("missing config")?;
        let emit = emit.context("missing output")?;
        let mut parser = serde_json::Deserializer::from_str(unsafe { text(payload)? });
        let batch = parser.deserialize_map(Fixed(config))?;
        parser.end()?;
        for (id, value) in batch {
            unsafe { emit(data, id, value.as_ptr(), ptr::null()) };
        }
        Ok((0, Vec::new()))
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nr_config_environment(
    config: Option<&Arc<Config>>,
    patch: *const c_char,
    data: *mut c_void,
    emit: Option<Sink>,
    out: *mut Reply,
) -> i32 {
    respond(out, || {
        let config = config.context("missing config")?;
        let emit = emit.context("missing output")?;
        let env = if patch.is_null() {
            config.environment.clone()
        } else {
            config.environment.with_patch(unsafe { text(patch)? })?
        };
        let ua = CString::new(env.user_agent())?;
        let languages = CString::new(env.accept_language())?;
        let output = env.json();
        let mut values = Vec::new();
        for (&id, member) in config.idl.members() {
            if member.action == "getter"
                && let Some(value) = env.value(&member.interface, &member.key)
            {
                values.push((id, CString::new(value.to_string())?));
            }
        }
        unsafe { emit(data, u32::MAX, ua.as_ptr(), languages.as_ptr()) };
        for (id, value) in values {
            unsafe { emit(data, id, value.as_ptr(), ptr::null()) };
        }
        Ok((0, output.into_bytes()))
    })
}
