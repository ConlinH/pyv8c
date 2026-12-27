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
}
use Field::*;
struct Setting(&'static str, &'static str, &'static str, Field);
const FIELDS: &[Setting] = &[
    Setting("navigator", "user_agent", "Navigator.userAgent", Text),
    Setting("navigator", "app_version", "Navigator.appVersion", Text),
    Setting("navigator", "platform", "Navigator.platform", Text),
    Setting("navigator", "vendor", "Navigator.vendor", Text),
    Setting("navigator", "webdriver", "Navigator.webdriver", Bool),
    Setting("navigator", "on_line", "Navigator.onLine", Bool),
    Setting(
        "device",
        "hardware_concurrency",
        "Navigator.hardwareConcurrency",
        Concurrency,
    ),
    Setting("device", "device_memory", "Navigator.deviceMemory", Memory),
    Setting(
        "device",
        "max_touch_points",
        "Navigator.maxTouchPoints",
        Dimension,
    ),
    Setting("locale", "language", "Navigator.language", Text),
    Setting("locale", "languages", "Navigator.languages", Languages),
    Setting("locale", "timezone", "", Timezone),
    Setting("viewport", "width", "Window.innerWidth", Dimension),
    Setting("viewport", "height", "Window.innerHeight", Dimension),
    Setting("viewport", "outer_width", "Window.outerWidth", Dimension),
    Setting("viewport", "outer_height", "Window.outerHeight", Dimension),
    Setting(
        "viewport",
        "device_scale_factor",
        "Window.devicePixelRatio",
        Scale,
    ),
    Setting("screen", "width", "Screen.width", Dimension),
    Setting("screen", "height", "Screen.height", Dimension),
    Setting("screen", "avail_width", "Screen.availWidth", Dimension),
    Setting("screen", "avail_height", "Screen.availHeight", Dimension),
    Setting("screen", "color_depth", "Screen.colorDepth", Depth),
    Setting("screen", "pixel_depth", "Screen.pixelDepth", Depth),
];
impl Field {
    fn accepts(self, v: &Value) -> bool {
        match self {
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

fn validate(settings: &Map<String, Value>) -> Result<()> {
    for (group, values) in settings {
        ensure!(
            FIELDS.iter().any(|s| s.0 == group),
            "unknown settings group {group}"
        );
        for (key, value) in values.as_object().context("invalid settings group")? {
            ensure!(
                FIELDS
                    .iter()
                    .any(|s| s.0 == group && s.1 == key && s.3.accepts(value)),
                "invalid setting {group}.{key}"
            );
        }
    }
    Ok(())
}

fn apply_patch(settings: &mut Map<String, Value>, raw: &str) -> Result<()> {
    let mut patch: Map<String, Value> = serde_json::from_str(raw)?;
    validate(&patch)?;
    if let Some(locale) = patch.get_mut("locale").and_then(Value::as_object_mut) {
        ensure!(
            !locale.contains_key("timezone")
                || locale.get("timezone") == settings.get("locale").and_then(|v| v.get("timezone")),
            "per-profile Intl timezone is not supported"
        );
        match (locale.get("language"), locale.get("languages")) {
            (Some(a), Some(b)) => {
                ensure!(a == &b[0], "locale.language must match the first language")
            }
            (Some(a), None) => {
                locale.insert("languages".into(), Value::Array(vec![a.clone()]));
            }
            (None, Some(b)) => {
                locale.insert("language".into(), b[0].clone());
            }
            _ => {}
        }
    }
    for (group, values) in patch {
        let Value::Object(fields) = values else {
            unreachable!()
        };
        settings
            .get_mut(&group)
            .and_then(Value::as_object_mut)
            .context("invalid environment group")?
            .extend(fields);
    }
    Ok(())
}

fn language_header(settings: &Map<String, Value>) -> Result<String> {
    let mut languages = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(tags) = settings
        .get("locale")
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
        validate(&settings)?;
        for Setting(group, key, _, _) in FIELDS {
            ensure!(
                settings.get(*group).and_then(|g| g.get(*key)).is_some(),
                "missing environment field {group}.{key}"
            );
        }
        ensure!(
            settings["locale"]["language"] == settings["locale"]["languages"][0],
            "locale.language must match the first language"
        );
        let ua = settings["navigator"]["user_agent"].as_str().unwrap();
        ensure!(
            ua.bytes().all(|c| (32..=126).contains(&c)),
            "invalid HTTP user agent"
        );
        let accept_language = language_header(&settings)?;
        Ok(Self(Arc::new(Effective {
            settings,
            accept_language,
        })))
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
    pub fn path(interface: &str, key: &str) -> Option<(&'static str, &'static str)> {
        let Setting(group, key, _, _) = field(interface, key)?;
        Some((*group, *key))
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
        let Setting(group, field, _, _) = field(interface, key)?;
        Some(&self.0.settings[*group][*field])
    }
}
fn field(interface: &str, key: &str) -> Option<&'static Setting> {
    if !matches!(interface, "Window" | "Screen" | "Navigator") {
        return None;
    }
    FIELDS
        .iter()
        .find(|f| f.2.split_once('.') == Some((interface, key)))
}
