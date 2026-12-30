//! Borrowed V8 previews. Only passive snapshots may survive the call.
use super::Plan;
use serde::Serialize;

#[repr(C)]
pub(super) struct RawValue {
    kind: u32,
    brand: u32,
    object: u64,
    number: f64,
    text: *const u16,
    length: usize,
}

// Keep numeric brands and handles in the hot path. Resolve names when draining.
pub(super) enum Snapshot {
    Null,
    Boolean(bool),
    Number(f64),
    Text(String),
    Object(u32, u64),
    Sized(&'static str, u64),
    Tagged(&'static str, Option<String>),
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Value<'a> {
    Null,
    Boolean(bool),
    Number(f64),
    Text(&'a str),
    Sized {
        #[serde(rename = "type")]
        kind: &'static str,
        length: u64,
    },
    Preview {
        #[serde(rename = "type")]
        kind: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        interface: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<&'a str>,
    },
}

impl Snapshot {
    pub(super) fn view<'a>(&'a self, plan: &'a Plan) -> Value<'a> {
        match self {
            Self::Null => Value::Null,
            Self::Boolean(b) => Value::Boolean(*b),
            Self::Number(n) => Value::Number(*n),
            Self::Text(text) => Value::Text(text),
            Self::Sized(kind, length) => Value::Sized {
                kind,
                length: *length,
            },
            Self::Object(brand, id) => Value::Preview {
                kind: "object",
                id: (*id != 0).then_some(*id),
                interface: plan
                    .interfaces
                    .get(*brand as usize)
                    .map(|row| plan.name(row.name)),
                value: None,
            },
            Self::Tagged(kind, value) => Value::Preview {
                kind,
                interface: None,
                id: None,
                value: value.as_deref(),
            },
        }
    }
}

impl RawValue {
    pub(super) fn object_id(&self) -> Option<u64> {
        (self.kind == 5).then_some(self.object)
    }

    pub(super) fn boolean(&self) -> Option<bool> {
        (self.kind == 2).then_some(self.number != 0.0)
    }

    fn text(&self) -> String {
        if self.length == 0 || self.text.is_null() {
            return String::new();
        }
        // The adapter bounds each UTF-16 span and keeps it alive until record returns.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(self.text, self.length) })
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        use Snapshot::*;
        let n = self.number;
        match self.kind {
            0 => Tagged("undefined", None),
            1 => Null,
            2 => Boolean(n != 0.0),
            3 if n.is_finite() => Number(n),
            3 => Tagged(
                "number",
                Some(
                    if n.is_nan() {
                        "NaN"
                    } else if n < 0.0 {
                        "-Infinity"
                    } else {
                        "Infinity"
                    }
                    .to_owned(),
                ),
            ),
            4 => Text(self.text()),
            5 => Object(self.brand, self.object),
            6 => Tagged("function", (self.length > 0).then(|| self.text())),
            7 => Tagged("promise", None),
            8 => Tagged("symbol", Some(self.text())),
            9 => Tagged(
                "bigint",
                (n == 0.0).then(|| (self.object as i64).to_string()),
            ),
            10 => Tagged("error", (self.length > 0).then(|| self.text())),
            11 => Tagged("proxy", None),
            13 => Sized("Array", self.object),
            14 => Sized("ArrayBuffer", self.object),
            15 => Sized("SharedArrayBuffer", self.object),
            16 => Sized("DataView", self.object),
            17 => {
                // Brand is the built-in view type, never a JS constructor lookup.
                const VIEWS: &[&str] = &[
                    "Int8Array",
                    "Uint8Array",
                    "Uint8ClampedArray",
                    "Int16Array",
                    "Uint16Array",
                    "Int32Array",
                    "Uint32Array",
                    "Float16Array",
                    "Float32Array",
                    "Float64Array",
                    "BigInt64Array",
                    "BigUint64Array",
                ];
                Sized(
                    VIEWS
                        .get(self.brand as usize)
                        .copied()
                        .unwrap_or("TypedArray"),
                    self.object,
                )
            }
            _ => Tagged("unknown", None),
        }
    }
}

#[repr(C)]
pub(super) struct Property {
    pub kind: u32,
    pub brand: u32,
    pub key: *const u16,
    pub length: usize,
}

#[repr(C)]
pub(super) struct Frame {
    pub script: *const u8,
    pub script_length: usize,
    pub function: *const u8,
    pub function_length: usize,
    pub script_id: u32,
    pub line: u32,
    pub column: u32,
    pub is_eval: u32,
}

#[repr(C)]
pub(super) struct Input {
    pub slot: u32,
    pub depth: u32,
    pub generation: u32,
    pub realm: u32,
    pub target: u32,
    pub flags: u32,
    pub script: *const u8,
    pub script_length: usize,
    pub receiver: RawValue,
    pub value: RawValue,
    pub error: RawValue,
    pub args: *const RawValue,
    pub count: usize,
    pub property: *const Property,
    pub call_id: u64,
    pub frames: *const [Frame; 2],
}

const _: () = assert!(size_of::<RawValue>() == 40 && size_of::<Property>() == 24);
const _: () = assert!(size_of::<Frame>() == 48 && std::mem::offset_of!(Frame, script_id) == 32);
const _: () = assert!(
    size_of::<Input>() == 200
        && std::mem::offset_of!(Input, property) == 176
        && std::mem::offset_of!(Input, frames) == 192
);
