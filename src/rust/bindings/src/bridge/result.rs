//! Each payload lease outlives V8 conversion, even if JS reenters the engine.
use crate::api::dom::collections::Slice;
use crate::bridge::arguments::{Blob, DomException, Object, Session, publish};
use std::ffi::c_void;

pub(crate) enum Return {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    Text(Vec<u16>),
    Strings(Vec<String>),
    Bind(Object),
    Bound(u64),
    Object(u64),
    SameObject(u64),
    TypeError(&'static str),
    OwnedTypeError(String),
    RangeError(&'static str),
    Exception(&'static str, &'static str),
    DomException(DomException),
    Iterator(Object),
    ForEach(Object),
    Bytes(Vec<u8>),
    Encoded { read: usize, bytes: Vec<u8> },
    Date(f64),
    Deferred(Read),
    Callback(u32, String),
    Pending(u64, Option<u64>),
    RejectReason(u64),
    Payload(Read, u64),
    Json(Vec<u16>),
    Actions(u32, u64),
    ExternalBytes(usize),
    Objects(Vec<crate::bridge::arguments::DataObject>),
    ObjectsWithRetain(Vec<crate::bridge::arguments::DataObject>),
    FrozenObjects(Vec<crate::bridge::arguments::DataObject>),
    FrozenNumbers(Vec<f64>),
    ScheduleCallback(u32),
    CancelCallback(u32),
    Items(Vec<ItemValue>),
    Serialized(Vec<u8>, u64),
    WriteView(Vec<u8>),
    RunScripts(u64),
    TypedBytes(u32, Vec<u8>),
    Retained,
    BindView(Object, Option<Vec<u8>>),
    ObjectView(u64, Option<Vec<u8>>),
    Record(Vec<RecordField>),
    ExternalBytesAndRetain(usize, u64),
    UndefinedAndRetain(u64),
    Observable(Vec<crate::bridge::arguments::DataObject>),
}

pub(crate) enum RecordField {
    Number(&'static str, f64),
    Boolean(&'static str, bool),
    Object(&'static str, u64),
    Text(&'static str, String),
    Uint8Array(&'static str, Vec<u8>),
    Json(&'static str, String),
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct DataField {
    name: *const u8,
    size: usize,
    kind: u32,
    brand: u32,
    handle: u64,
    number: f64,
}
const _: () = assert!(size_of::<DataField>() == 40);

pub(crate) enum ItemValue {
    Text(String),
    Object(crate::bridge::arguments::DataObject),
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(crate) struct DataItem {
    pub(crate) object: crate::bridge::arguments::DataObject,
    pub(crate) text: Slice,
}
const _: () = assert!(size_of::<DataItem>() == 32);

pub(crate) enum Read {
    Text(Blob),
    Buffer(Blob),
    Bytes(Blob),
    Json(String),
    Callback(String),
    Boolean(bool),
}

#[repr(u32)]
#[derive(Default)]
enum Kind {
    #[default]
    Undefined,
    Null,
    Boolean,
    Number,
    Text,
    Strings,
    Bind,
    Object,
    SameObject,
    TypeError,
    RangeError,
    Throw,
    Iterator,
    ForEach,
    Bytes,
    Encoded,
    Date,
    Deferred,
    Buffer,
    Json,
    RejectReason,
    Actions,
    Deadline,
    ExternalBytes,
    Objects,
    Serialized,
    WriteView,
    Items,
    RunScripts,
    Record,
    Retained,
    BindView,
    ObjectView,
    Observable,
    ScheduleCallback,
    CancelCallback,
    FrozenNumbers,
    FrozenObjects,
    Callback,
    EffectTask,
    RejectionTask,
}
#[repr(C)]
#[derive(Default)]
pub(crate) struct DataReply {
    kind: Kind,
    brand: u32,
    handle: u64,
    number: f64,
    related: u64,
    data: *const c_void,
    size: usize,
    storage: *mut Storage,
}
const _: () = assert!(size_of::<DataReply>() == 56);

// The views never outlive the strings. A Blob read keeps the immutable
// backing alive directly until the one copy into V8's writable buffer.
enum Storage {
    Text(Vec<u16>),
    Bytes(Vec<u8>),
    Numbers(Vec<f64>),
    Blob(Blob),
    Strings {
        _strings: Vec<String>,
        views: Vec<Slice>,
    },
    Objects(Vec<crate::bridge::arguments::DataObject>),
    Items {
        _strings: Vec<String>,
        views: Vec<DataItem>,
    },
    Fields {
        fields: Vec<DataField>,
        _buffers: Vec<Box<[u8]>>,
    },
}
impl DataReply {
    pub(crate) fn observer_entries(items: Vec<crate::bridge::arguments::DataObject>) -> Self {
        let mut reply = Self::payload(Kind::Objects, Storage::Objects(items));
        reply.related = 1;
        reply
    }

    pub(crate) fn deadline(handle: u64) -> Self {
        Self {
            kind: Kind::Deadline,
            handle,
            ..Default::default()
        }
    }
    pub(crate) fn effect_task(handle: u64) -> Self {
        Self {
            kind: Kind::EffectTask,
            handle,
            ..Default::default()
        }
    }
    pub(crate) fn rejection_task(handle: u64, handled: bool) -> Self {
        Self {
            kind: Kind::RejectionTask,
            brand: u32::from(handled),
            handle,
            ..Default::default()
        }
    }
    pub(crate) fn exception(object: crate::bridge::arguments::DataObject) -> Self {
        Self {
            kind: Kind::Throw,
            handle: object.handle,
            brand: object.brand,
            ..Default::default()
        }
    }

    fn payload(kind: Kind, storage: Storage) -> Self {
        let (data, size) = match &storage {
            Storage::Text(t) => (t.as_ptr().cast(), t.len()),
            Storage::Bytes(b) => (b.as_ptr().cast(), b.len()),
            Storage::Numbers(n) => (n.as_ptr().cast(), n.len()),
            Storage::Blob(b) => (b.bytes().as_ptr().cast(), b.bytes().len()),
            Storage::Strings { views, .. } => (views.as_ptr().cast(), views.len()),
            Storage::Objects(items) => (items.as_ptr().cast(), items.len()),
            Storage::Items { views, .. } => (views.as_ptr().cast(), views.len()),
            Storage::Fields { fields, .. } => (fields.as_ptr().cast(), fields.len()),
        };
        Self {
            kind,
            data,
            size,
            storage: Box::into_raw(Box::new(storage)),
            ..Default::default()
        }
    }
}
impl Read {
    pub(crate) fn complete(self) -> DataReply {
        match self {
            Self::Text(b) => DataReply::payload(Kind::Text, Storage::Text(b.text())),
            Self::Buffer(b) => DataReply::payload(Kind::Buffer, Storage::Blob(b)),
            Self::Bytes(b) => DataReply::payload(Kind::Bytes, Storage::Blob(b)),
            Self::Callback(text) => {
                DataReply::payload(Kind::Callback, Storage::Text(text.encode_utf16().collect()))
            }
            Self::Json(text) => {
                DataReply::payload(Kind::Json, Storage::Text(text.encode_utf16().collect()))
            }
            Self::Boolean(value) => DataReply {
                kind: Kind::Boolean,
                handle: value.into(),
                ..Default::default()
            },
        }
    }
}

impl Return {
    pub(crate) fn lower(self, session: &mut Session, realm: u32) -> Option<DataReply> {
        let mut out = DataReply::default();
        out.kind = match self {
            Self::Undefined => Kind::Undefined,
            Self::UndefinedAndRetain(owner) => {
                out.related = owner;
                Kind::Undefined
            }
            Self::ExternalBytes(bytes) => {
                out.size = bytes;
                Kind::ExternalBytes
            }
            Self::ExternalBytesAndRetain(bytes, owner) => {
                out.size = bytes;
                out.related = owner;
                Kind::ExternalBytes
            }
            Self::Retained => Kind::Retained,
            Self::TypedBytes(kind, bytes) => {
                let mut reply = DataReply::payload(Kind::Bytes, Storage::Bytes(bytes));
                reply.brand = kind;
                return Some(reply);
            }
            Self::BindView(value, bytes) => {
                let handle = session.insert(value);
                if let Some(bytes) = bytes {
                    let mut reply = DataReply::payload(Kind::BindView, Storage::Bytes(bytes));
                    reply.handle = handle;
                    reply.related = 1;
                    return Some(reply);
                }
                out.handle = handle;
                Kind::BindView
            }
            Self::ObjectView(handle, bytes) => {
                let brand = *session
                    .plan
                    .classes
                    .get(session.objects.get(&handle)?.interface())?;
                if let Some(bytes) = bytes {
                    let mut reply = DataReply::payload(Kind::ObjectView, Storage::Bytes(bytes));
                    reply.handle = handle;
                    reply.brand = brand;
                    reply.related = 1;
                    return Some(reply);
                }
                out.handle = handle;
                out.brand = brand;
                Kind::ObjectView
            }
            Self::Record(fields) => {
                let mut lowered = Vec::with_capacity(fields.len());
                let mut buffers: Vec<Box<[u8]>> = Vec::new();
                for field in fields {
                    lowered.push(match field {
                        RecordField::Number(name, number) => DataField {
                            name: name.as_ptr(),
                            size: name.len(),
                            kind: 0,
                            number,
                            ..Default::default()
                        },
                        RecordField::Boolean(name, flag) => DataField {
                            name: name.as_ptr(),
                            size: name.len(),
                            kind: 1,
                            handle: u64::from(flag),
                            ..Default::default()
                        },
                        RecordField::Object(name, handle) => {
                            let brand = *session
                                .plan
                                .classes
                                .get(session.objects.get(&handle)?.interface())?;
                            DataField {
                                name: name.as_ptr(),
                                size: name.len(),
                                kind: 2,
                                brand,
                                handle,
                                ..Default::default()
                            }
                        }
                        RecordField::Text(name, text) => {
                            let buf: Box<[u8]> = text.into_bytes().into_boxed_slice();
                            let len = u32::try_from(buf.len()).ok()?;
                            let ptr = if buf.is_empty() {
                                0
                            } else {
                                buf.as_ptr() as usize as u64
                            };
                            buffers.push(buf);
                            DataField {
                                name: name.as_ptr(),
                                size: name.len(),
                                kind: 3,
                                brand: len,
                                handle: ptr,
                                ..Default::default()
                            }
                        }
                        RecordField::Uint8Array(name, bytes) => {
                            let buf: Box<[u8]> = bytes.into_boxed_slice();
                            let len = u32::try_from(buf.len()).ok()?;
                            let ptr = if buf.is_empty() {
                                0
                            } else {
                                buf.as_ptr() as usize as u64
                            };
                            buffers.push(buf);
                            DataField {
                                name: name.as_ptr(),
                                size: name.len(),
                                kind: 4,
                                brand: len,
                                handle: ptr,
                                ..Default::default()
                            }
                        }
                        RecordField::Json(name, json) => {
                            let buf: Box<[u8]> = json.into_bytes().into_boxed_slice();
                            let len = u32::try_from(buf.len()).ok()?;
                            let ptr = if buf.is_empty() {
                                0
                            } else {
                                buf.as_ptr() as usize as u64
                            };
                            buffers.push(buf);
                            DataField {
                                name: name.as_ptr(),
                                size: name.len(),
                                kind: 5,
                                brand: len,
                                handle: ptr,
                                ..Default::default()
                            }
                        }
                    });
                }
                return Some(DataReply::payload(
                    Kind::Record,
                    Storage::Fields {
                        fields: lowered,
                        _buffers: buffers,
                    },
                ));
            }
            Self::Null => Kind::Null,
            Self::Boolean(b) => {
                out.handle = b.into();
                Kind::Boolean
            }
            Self::Number(n) => {
                out.number = n;
                Kind::Number
            }
            Self::Date(n) => {
                out.number = n;
                Kind::Date
            }
            Self::Json(text) => return Some(DataReply::payload(Kind::Json, Storage::Text(text))),
            Self::Payload(read, token) => {
                let mut reply = read.complete();
                reply.related = token;
                return Some(reply);
            }
            Self::Pending(ticket, signal) => {
                out.handle = ticket;
                out.related = signal.unwrap_or_default();
                Kind::Deferred
            }
            Self::RejectReason(signal) => {
                out.handle = signal;
                Kind::RejectReason
            }
            Self::Actions(owner, token) => {
                out.related = owner.into();
                out.handle = token;
                Kind::Actions
            }
            Self::Text(text) => return Some(DataReply::payload(Kind::Text, Storage::Text(text))),
            Self::Strings(items) => {
                let views = items.iter().map(|s| Slice::from(s.as_str())).collect();
                return Some(DataReply::payload(
                    Kind::Strings,
                    Storage::Strings {
                        _strings: items,
                        views,
                    },
                ));
            }
            Self::Bytes(bytes) => {
                return Some(DataReply::payload(Kind::Bytes, Storage::Bytes(bytes)));
            }
            Self::WriteView(bytes) => {
                return Some(DataReply::payload(Kind::WriteView, Storage::Bytes(bytes)));
            }
            Self::Serialized(bytes, token) => {
                let mut reply = DataReply::payload(Kind::Serialized, Storage::Bytes(bytes));
                reply.related = token;
                return Some(reply);
            }
            Self::Objects(items) => {
                return Some(DataReply::payload(Kind::Objects, Storage::Objects(items)));
            }
            Self::ObjectsWithRetain(items) => {
                return Some(DataReply::observer_entries(items));
            }
            Self::FrozenObjects(items) => {
                return Some(DataReply::payload(
                    Kind::FrozenObjects,
                    Storage::Objects(items),
                ));
            }
            Self::FrozenNumbers(nums) => {
                return Some(DataReply::payload(
                    Kind::FrozenNumbers,
                    Storage::Numbers(nums),
                ));
            }
            Self::ScheduleCallback(id) => {
                out.handle = id.into();
                Kind::ScheduleCallback
            }
            Self::CancelCallback(id) => {
                out.handle = id.into();
                Kind::CancelCallback
            }
            Self::Observable(items) => {
                return Some(DataReply::payload(
                    Kind::Observable,
                    Storage::Objects(items),
                ));
            }
            Self::Items(items) => {
                let mut strings = Vec::with_capacity(items.len());
                let mut slots = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        ItemValue::Text(s) => {
                            let idx = strings.len();
                            strings.push(s);
                            slots.push(Err(idx));
                        }
                        ItemValue::Object(obj) => slots.push(Ok(obj)),
                    }
                }
                let views = slots
                    .into_iter()
                    .map(|slot| match slot {
                        Ok(object) => DataItem {
                            object,
                            text: Slice::default(),
                        },
                        Err(idx) => DataItem {
                            object: crate::bridge::arguments::DataObject::default(),
                            text: Slice::from(strings[idx].as_str()),
                        },
                    })
                    .collect();
                return Some(DataReply::payload(
                    Kind::Items,
                    Storage::Items {
                        _strings: strings,
                        views,
                    },
                ));
            }
            Self::Encoded { read, bytes } => {
                out = DataReply::payload(Kind::Encoded, Storage::Bytes(bytes));
                out.number = read as f64;
                Kind::Encoded
            }
            Self::Bound(id) => {
                out.handle = id;
                let has_signal = crate::api::events::attach(session, id);
                let has_pending = session.effects.has_pending_commands(id);
                out.related = u64::from(has_signal || has_pending);
                Kind::Bind
            }
            Self::Bind(value) => {
                out.handle = session.insert(value);
                out.related = u64::from(crate::api::events::attach(session, out.handle));
                Kind::Bind
            }
            Self::Object(id) | Self::SameObject(id) => {
                out.brand = *session
                    .plan
                    .classes
                    .get(session.objects.get(&id)?.interface())?;
                out.handle = id;
                out.related = u64::from(crate::api::events::attach(session, id));
                if matches!(self, Self::SameObject(_)) {
                    Kind::SameObject
                } else {
                    Kind::Object
                }
            }
            Self::Exception(name, message) => {
                let err = publish(
                    session,
                    DomException::new(message.into(), name.into()).into_object(),
                )?;
                return Some(DataReply::exception(err));
            }
            Self::DomException(error) => {
                let err = publish(session, error.into_object())?;
                return Some(DataReply::exception(err));
            }
            Self::TypeError(reason) | Self::RangeError(reason) => {
                out.data = reason.as_ptr().cast();
                out.size = reason.len();
                if matches!(self, Self::RangeError(_)) {
                    Kind::RangeError
                } else {
                    Kind::TypeError
                }
            }
            Self::OwnedTypeError(reason) => {
                return Some(DataReply::payload(
                    Kind::TypeError,
                    Storage::Bytes(reason.into_bytes()),
                ));
            }
            Self::Iterator(cursor) => {
                out = DataReply::payload(
                    Kind::Iterator,
                    Storage::Text(cursor.interface().encode_utf16().collect()),
                );
                out.handle = session.insert(cursor);
                Kind::Iterator
            }
            Self::ForEach(cursor) => {
                out.handle = session.insert(cursor);
                Kind::ForEach
            }
            Self::RunScripts(cursor) => {
                out.handle = cursor;
                Kind::RunScripts
            }
            Self::Callback(argument, args) => {
                let ticket = session.allocate_id();
                if let Some(timeline) = session.timelines.get_mut(&realm) {
                    timeline.reads.push_back((ticket, Read::Callback(args)));
                    out.handle = ticket;
                    out.brand = argument;
                }
                Kind::Callback
            }
            Self::Deferred(read) => {
                // A retained method of a retired Realm has no task destination.
                let ticket = session.allocate_id();
                if let Some(timeline) = session.timelines.get_mut(&realm) {
                    timeline.reads.push_back((ticket, read));
                    out.handle = ticket;
                }
                Kind::Deferred
            }
        };
        Some(out)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_data_drop(storage: *mut Storage) {
    if !storage.is_null() {
        drop(unsafe { Box::from_raw(storage) });
    }
}
