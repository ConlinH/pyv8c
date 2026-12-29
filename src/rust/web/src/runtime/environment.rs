//! A Profile's immutable settings are separate from the shared IDL plan.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;

pub fn object(brand: &'static str) -> Option<crate::object::Object> {
    match brand {
        "Navigator" | "WorkerNavigator" => Some(crate::object::Object::new(brand, None, ())),
        "Screen" => Some(crate::runtime::events::target_for(brand)),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum Field {
    Text,
    Bool,
    Dimension,
    Depth,
    Concurrency,
    Memory,
    Scale,
    Languages,
    Timezone,
    Plugins,
    NetworkType,
    NonNegative,
    Duration,
    Level,
}
use Field::*;
struct Setting(&'static [&'static str], &'static str, Field);
const FIELDS: &[Setting] = &[
    Setting(&["navigator", "user_agent"], "Navigator.userAgent", Text),
    Setting(&["navigator", "app_version"], "Navigator.appVersion", Text),
    Setting(&["navigator", "vendor"], "Navigator.vendor", Text),
    Setting(&["navigator", "platform"], "Navigator.platform", Text),
    Setting(&["navigator", "webdriver"], "Navigator.webdriver", Bool),
    Setting(&["navigator", "on_line"], "Navigator.onLine", Bool),
    Setting(&["navigator", "language"], "Navigator.language", Text),
    Setting(
        &["navigator", "languages"],
        "Navigator.languages",
        Languages,
    ),
    Setting(
        &["navigator", "hardware_concurrency"],
        "Navigator.hardwareConcurrency",
        Concurrency,
    ),
    Setting(
        &["navigator", "device_memory"],
        "Navigator.deviceMemory",
        Memory,
    ),
    Setting(
        &["navigator", "max_touch_points"],
        "Navigator.maxTouchPoints",
        Dimension,
    ),
    Setting(
        &["navigator", "connection", "effective_type"],
        "NetworkInformation.effectiveType",
        NetworkType,
    ),
    Setting(
        &["navigator", "connection", "rtt"],
        "NetworkInformation.rtt",
        Depth,
    ),
    Setting(
        &["navigator", "connection", "downlink"],
        "NetworkInformation.downlink",
        NonNegative,
    ),
    Setting(
        &["navigator", "connection", "save_data"],
        "NetworkInformation.saveData",
        Bool,
    ),
    Setting(
        &["navigator", "battery", "charging"],
        "BatteryManager.charging",
        Bool,
    ),
    Setting(
        &["navigator", "battery", "charging_time"],
        "BatteryManager.chargingTime",
        Duration,
    ),
    Setting(
        &["navigator", "battery", "discharging_time"],
        "BatteryManager.dischargingTime",
        Duration,
    ),
    Setting(
        &["navigator", "battery", "level"],
        "BatteryManager.level",
        Level,
    ),
    Setting(&["navigator", "plugins"], "", Plugins),
    Setting(&["window", "inner_width"], "Window.innerWidth", Dimension),
    Setting(&["window", "inner_height"], "Window.innerHeight", Dimension),
    Setting(&["window", "outer_width"], "Window.outerWidth", Dimension),
    Setting(&["window", "outer_height"], "Window.outerHeight", Dimension),
    Setting(
        &["window", "device_pixel_ratio"],
        "Window.devicePixelRatio",
        Scale,
    ),
    Setting(&["screen", "width"], "Screen.width", Dimension),
    Setting(&["screen", "height"], "Screen.height", Dimension),
    Setting(&["screen", "avail_width"], "Screen.availWidth", Dimension),
    Setting(&["screen", "avail_height"], "Screen.availHeight", Dimension),
    Setting(&["screen", "color_depth"], "Screen.colorDepth", Depth),
    Setting(&["screen", "pixel_depth"], "Screen.pixelDepth", Depth),
    Setting(&["intl", "timezone"], "", Timezone),
];
impl Field {
    fn accepts(self, v: &Value) -> bool {
        match self {
            Plugins => v.is_array(),
            NetworkType => matches!(v.as_str(), Some("slow-2g" | "2g" | "3g" | "4g")),
            NonNegative => v.as_f64().is_some_and(|n| n >= 0.),
            Duration => v.is_null() || NonNegative.accepts(v),
            Level => v.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)),
            Text | Timezone => v.is_string(),
            Bool => v.is_boolean(),
            Dimension => v.as_u64().is_some_and(|n| n <= i32::MAX as u64),
            Depth => v.as_u64().is_some_and(|n| n <= u32::MAX as u64),
            Concurrency => v
                .as_u64()
                .is_some_and(|n| (1..=9_007_199_254_740_991).contains(&n)),
            Memory => v
                .as_f64()
                .is_some_and(|n| (n as f32).is_finite() && n as f32 > 0.0),
            Scale => v.as_f64().is_some_and(|n| n > 0.0),
            Languages => v.as_array().is_some_and(|a| {
                !a.is_empty() && a.iter().all(|s| s.as_str().is_some_and(|s| !s.is_empty()))
            }),
        }
    }
}

fn validate<'a>(values: &'a Map<String, Value>, path: &mut Vec<&'a str>) -> Result<()> {
    for (key, value) in values {
        path.push(key);
        let setting = FIELDS
            .iter()
            .find(|s| s.0.starts_with(path))
            .with_context(|| format!("unknown environment field {}", path.join(".")))?;
        if setting.0.len() == path.len() {
            ensure!(
                setting.2.accepts(value),
                "invalid setting {}",
                path.join(".")
            );
        } else {
            let children = value
                .as_object()
                .with_context(|| format!("expected object at {}", path.join(".")))?;
            validate(children, path)?;
        }
        path.pop();
    }
    Ok(())
}

// Only objects merge. Arrays and explicit null durations replace the inherited value.
fn merge(settings: &mut Map<String, Value>, patch: Map<String, Value>) {
    for (key, value) in patch {
        match (settings.get_mut(&key), value) {
            (Some(Value::Object(target)), Value::Object(children)) => merge(target, children),
            (_, value) => {
                settings.insert(key, value);
            }
        }
    }
}

fn apply_patch(settings: &mut Map<String, Value>, raw: &str) -> Result<()> {
    let mut patch: Map<String, Value> = serde_json::from_str(raw)?;
    validate(&patch, &mut Vec::new())?;
    if let Some(zone) = patch.get("intl").and_then(|v| v.get("timezone")) {
        ensure!(
            Some(zone) == settings.get("intl").and_then(|v| v.get("timezone")),
            "per-profile Intl timezone is not supported"
        );
    }
    if let Some(nav) = patch.get_mut("navigator").and_then(Value::as_object_mut) {
        match (nav.get("language"), nav.get("languages")) {
            (Some(a), Some(b)) => {
                ensure!(
                    a == &b[0],
                    "navigator.language must match the first language"
                )
            }
            (Some(a), None) => {
                nav.insert("languages".into(), Value::Array(vec![a.clone()]));
            }
            (None, Some(b)) => {
                nav.insert("language".into(), b[0].clone());
            }
            _ => {}
        }
    }
    merge(settings, patch);
    Ok(())
}

fn lookup<'a>(settings: &'a Map<String, Value>, path: &[&str]) -> Option<&'a Value> {
    let (group, fields) = path.split_first()?;
    fields
        .iter()
        .try_fold(settings.get(*group)?, |v, key| v.get(*key))
}

fn language_header(settings: &Map<String, Value>) -> Result<String> {
    let mut languages = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(tags) = settings
        .get("navigator")
        .and_then(|v| v.get("languages"))
        .and_then(Value::as_array)
    {
        for tag in tags {
            let tag = tag.as_str().unwrap_or_default();
            ensure!(
                    tag.split('-')
                        .all(|part| !part.is_empty()
                            && part.bytes().all(|b| b.is_ascii_alphanumeric())),
                    "invalid HTTP language tag"
                );
            if seen.insert(tag.to_ascii_lowercase()) {
                languages.push(tag);
            }
        }
    }
    Ok(languages
        .iter()
        .enumerate()
        .map(|(i, tag)| {
            if i == 0 {
                tag.to_string()
            } else {
                format!("{tag};q=0.{}", 10 - i.min(9))
            }
        })
        .collect::<Vec<_>>()
        .join(","))
}

#[derive(Clone, Debug)]
pub struct Environment(Arc<Effective>);

#[derive(Debug)]
struct Effective {
    settings: Map<String, Value>,
    accept_language: String,
    plugins: super::plugins::Catalog,
}

impl Default for Environment {
    fn default() -> Self {
        Self::new("154.0.8030.0", None, None).expect("bundled environment")
    }
}

impl Serialize for Environment {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.settings.serialize(s)
    }
}
impl<'de> Deserialize<'de> for Environment {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::build(Map::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

impl Environment {
    pub fn new(version: &str, browser: Option<&str>, profile: Option<&str>) -> Result<Self> {
        let (defaults, browser) = match version {
            "145.0.7632.162" => (
                include_str!("../../../../../envs/145.0.7632.162.json"),
                browser,
            ),
            "154.0.8030.0" => (
                include_str!("../../../../../envs/154.0.8030.0.json"),
                browser,
            ),
            _ => (
                browser.context("supply a complete environment for this IDL version")?,
                None,
            ),
        };
        let mut settings = serde_json::from_str(defaults)?;
        for patch in [browser, profile].into_iter().flatten() {
            apply_patch(&mut settings, patch)?;
        }
        Self::build(settings)
    }

    fn build(settings: Map<String, Value>) -> Result<Self> {
        validate(&settings, &mut Vec::new())?;
        for Setting(path, _, _) in FIELDS {
            ensure!(
                lookup(&settings, path).is_some(),
                "missing environment field {}",
                path.join(".")
            );
        }
        ensure!(
            settings["navigator"]["language"] == settings["navigator"]["languages"][0],
            "navigator.language must match the first language"
        );
        let ua = settings["navigator"]["user_agent"].as_str().unwrap();
        ensure!(
            ua.bytes().all(|c| (32..=126).contains(&c)),
            "invalid HTTP user agent"
        );
        let accept_language = language_header(&settings)?;
        Ok(Self(Arc::new(Effective {
            plugins: super::plugins::Catalog::parse(&settings["navigator"]["plugins"])?,
            settings,
            accept_language,
        })))
    }

    pub fn plugins(&self) -> super::plugins::Plugins<'_> {
        super::plugins::Plugins {
            values: self.0.settings["navigator"]["plugins"].as_array().unwrap(),
            catalog: &self.0.plugins,
        }
    }
    pub fn user_agent(&self) -> &str {
        self.0.settings["navigator"]["user_agent"].as_str().unwrap()
    }
    pub fn accept_language(&self) -> &str {
        &self.0.accept_language
    }
    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("valid JSON")
    }
    pub fn override_slot<'a>(
        patch: &'a mut Value,
        interface: &str,
        key: &str,
    ) -> Option<&'a mut Value> {
        let path = field(interface, key)?.0;
        Some(path.iter().fold(patch, |value, key| &mut value[*key]))
    }
    pub fn shares_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn with_patch(&self, text: &str) -> Result<Self> {
        let mut settings = self.0.settings.clone();
        apply_patch(&mut settings, text)?;
        if settings == self.0.settings {
            return Ok(self.clone());
        }
        Self::build(settings)
    }
    pub fn supports(interface: &str, key: &str) -> bool {
        field(interface, key).is_some()
    }
    pub fn value(&self, interface: &str, key: &str) -> Option<&Value> {
        lookup(&self.0.settings, field(interface, key)?.0)
    }
}
fn field(interface: &str, key: &str) -> Option<&'static Setting> {
    if !matches!(
        interface,
        "Window" | "Screen" | "Navigator" | "NetworkInformation" | "BatteryManager"
    ) {
        return None;
    }
    FIELDS
        .iter()
        .find(|f| f.1.split_once('.') == Some((interface, key)))
}
