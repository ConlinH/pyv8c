//! Owner-local Web Streams bindings (WHATWG Streams Standard).
//! All stream state, queues, locks, and lifecycle live in Rust; JS values are
//! held by ID in the owning Context's `ValueKey()` map via `bridge::script_ops`.
pub(crate) mod builtin;
pub(crate) mod pipe;
pub(crate) mod readable;
pub(crate) mod transform;
pub(crate) mod writable;

use crate::bridge::script_ops::{JsType, ScriptCtx, ScriptEngine};
use crate::runtime::objects::Cleanup;
use crate::runtime::session::Session;
use pyv8c_web::Action;
use pyv8c_web::object::Object;
use std::collections::HashMap;

/// Sentinel object stored inside `ObjectStore` for stream wrappers so V8
/// brand checks and weak-callback cleanup route through `Cleanup::Streams`.
#[allow(dead_code)]
pub(crate) struct StreamTag {
    pub(crate) realm: u32,
    pub(crate) kind: StreamObjKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StreamObjKind {
    Readable,
    DefaultReader,
    DefaultController,
    ByobReader,
    ByteController,
    ByobRequest,
    Writable,
    Writer,
    WritableController,
    Transform,
    TransformController,
    ByteLengthStrategy,
    CountStrategy,
    TextEncoderStream,
    TextDecoderStream,
    CompressionStream,
    DecompressionStream,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) readables: HashMap<u64, readable::ReadableState>,
    pub(crate) default_readers: HashMap<u64, u64>, // reader_id -> stream_id
    pub(crate) default_controllers: HashMap<u64, u64>, // ctrl_id -> stream_id
    pub(crate) byob_readers: HashMap<u64, u64>,    // reader_id -> stream_id
    pub(crate) byte_controllers: HashMap<u64, u64>, // ctrl_id -> stream_id
    pub(crate) byob_requests: HashMap<u64, readable::ByobRequestState>,
    pub(crate) writables: HashMap<u64, writable::WritableState>,
    pub(crate) writers: HashMap<u64, u64>, // writer_id -> stream_id
    pub(crate) writable_controllers: HashMap<u64, u64>, // ctrl_id -> stream_id
    pub(crate) transforms: HashMap<u64, transform::TransformState>,
    pub(crate) transform_controllers: HashMap<u64, u64>, // ctrl_id -> transform_id
    pub(crate) strategies: HashMap<u64, transform::StrategyState>,
    pub(crate) builtins: HashMap<u64, builtin::BuiltinState>,
    /// Per-realm cached strategy `size` functions (ValueId, callback_id).
    pub(crate) byte_len_size_fn: HashMap<u32, (u64, u64)>,
    pub(crate) count_size_fn: HashMap<u32, (u64, u64)>,
    /// Per-realm cached `stream_id` -> `ValueId` weak mapping avoided by holding
    /// strong ValueIds inside stream state and dropping them when retired/released.
    pub(crate) pipes: HashMap<u64, pipe::PipeState>,
    pub(crate) stream_realms: HashMap<u64, u32>,
}

impl State {
    pub(crate) fn release(&mut self, id: u64, script: &mut ScriptEngine) {
        let realm = self.stream_realms.remove(&id).unwrap_or(0);
        if let Some(st) = self.readables.remove(&id) {
            st.drop_values(realm, script);
        }
        self.default_readers.remove(&id);
        self.default_controllers.remove(&id);
        self.byob_readers.remove(&id);
        self.byte_controllers.remove(&id);
        if let Some(req) = self.byob_requests.remove(&id) {
            script.queue_drop(realm, req.view_val);
        }
        if let Some(st) = self.writables.remove(&id) {
            st.drop_values(realm, script);
        }
        self.writers.remove(&id);
        self.writable_controllers.remove(&id);
        if let Some(st) = self.transforms.remove(&id) {
            st.drop_values(realm, script);
        }
        self.transform_controllers.remove(&id);
        self.strategies.remove(&id);
        if let Some(b) = self.builtins.remove(&id) {
            script.queue_drop(realm, b.readable_val);
            script.queue_drop(realm, b.writable_val);
        }
    }

    pub(crate) fn retire(&mut self, realm: u32, script: &mut ScriptEngine) {
        let ids: Vec<u64> = self
            .stream_realms
            .iter()
            .filter_map(|(&id, &r)| (r == realm).then_some(id))
            .collect();
        for id in ids {
            self.release(id, script);
        }
        self.pipes.retain(|_, p| {
            if p.realm == realm {
                script.queue_drop(realm, p.abort_res);
                script.queue_drop(realm, p.signal_val);
                false
            } else {
                true
            }
        });
        if let Some((v, cb)) = self.byte_len_size_fn.remove(&realm) {
            script.queue_drop(realm, v);
            script.remove_callback(cb);
        }
        if let Some((v, cb)) = self.count_size_fn.remove(&realm) {
            script.queue_drop(realm, v);
            script.remove_callback(cb);
        }
    }
}

pub(crate) fn insert_stream_obj(
    session: &mut Session,
    realm: u32,
    interface: &'static str,
    kind: StreamObjKind,
) -> (u64, u32) {
    let brand = *session.plan.classes.get(interface).unwrap_or(&0);
    let id = session.insert_owned(
        Cleanup::Streams,
        Object::host_object_with_base(interface, interface, StreamTag { realm, kind }),
    );
    session.streams.stream_realms.insert(id, realm);
    (id, brand)
}

pub(crate) fn is_unusable_readable(session: &Session, id: u64) -> bool {
    session
        .streams
        .readables
        .get(&id)
        .is_some_and(|r| r.locked() || r.disturbed)
}

pub(crate) fn is_disturbed_readable(session: &Session, id: u64) -> bool {
    session
        .streams
        .readables
        .get(&id)
        .is_some_and(|r| r.disturbed)
}

/// Link-time registration returning `Some(required_arguments)` for every member
/// routed through `Route::Script` / `Target::Script`.
pub(crate) fn signature(owner: &str, key: &str, action: Action) -> Option<u32> {
    use Action::*;
    Some(match (owner, key, action) {
        // ReadableStream
        ("ReadableStream", "constructor", Construct) => 0,
        ("ReadableStream", "locked", Get) => 0,
        ("ReadableStream", "cancel", Method) => 0,
        ("ReadableStream", "getReader", Method) => 0,
        ("ReadableStream", "pipeThrough", Method) => 1,
        ("ReadableStream", "pipeTo", Method) => 1,
        ("ReadableStream", "tee", Method) => 0,
        ("ReadableStream", "values", Method) => 0,
        // ReadableStreamDefaultReader
        ("ReadableStreamDefaultReader", "constructor", Construct) => 1,
        ("ReadableStreamDefaultReader", "closed", Get) => 0,
        ("ReadableStreamDefaultReader", "cancel", Method) => 0,
        ("ReadableStreamDefaultReader", "read", Method) => 0,
        ("ReadableStreamDefaultReader", "releaseLock", Method) => 0,
        // ReadableStreamDefaultController
        ("ReadableStreamDefaultController", "desiredSize", Get) => 0,
        ("ReadableStreamDefaultController", "close", Method) => 0,
        ("ReadableStreamDefaultController", "enqueue", Method) => 0,
        ("ReadableStreamDefaultController", "error", Method) => 0,
        // ReadableStreamBYOBReader
        ("ReadableStreamBYOBReader", "constructor", Construct) => 1,
        ("ReadableStreamBYOBReader", "closed", Get) => 0,
        ("ReadableStreamBYOBReader", "cancel", Method) => 0,
        ("ReadableStreamBYOBReader", "read", Method) => 1,
        ("ReadableStreamBYOBReader", "releaseLock", Method) => 0,
        // ReadableByteStreamController
        ("ReadableByteStreamController", "byobRequest", Get) => 0,
        ("ReadableByteStreamController", "desiredSize", Get) => 0,
        ("ReadableByteStreamController", "close", Method) => 0,
        ("ReadableByteStreamController", "enqueue", Method) => 1,
        ("ReadableByteStreamController", "error", Method) => 0,
        // ReadableStreamBYOBRequest
        ("ReadableStreamBYOBRequest", "view", Get) => 0,
        ("ReadableStreamBYOBRequest", "respond", Method) => 1,
        ("ReadableStreamBYOBRequest", "respondWithNewView", Method) => 1,
        // WritableStream
        ("WritableStream", "constructor", Construct) => 0,
        ("WritableStream", "locked", Get) => 0,
        ("WritableStream", "abort", Method) => 0,
        ("WritableStream", "close", Method) => 0,
        ("WritableStream", "getWriter", Method) => 0,
        // WritableStreamDefaultWriter
        ("WritableStreamDefaultWriter", "constructor", Construct) => 1,
        ("WritableStreamDefaultWriter", "closed", Get) => 0,
        ("WritableStreamDefaultWriter", "desiredSize", Get) => 0,
        ("WritableStreamDefaultWriter", "ready", Get) => 0,
        ("WritableStreamDefaultWriter", "abort", Method) => 0,
        ("WritableStreamDefaultWriter", "close", Method) => 0,
        ("WritableStreamDefaultWriter", "releaseLock", Method) => 0,
        ("WritableStreamDefaultWriter", "write", Method) => 0,
        // WritableStreamDefaultController
        ("WritableStreamDefaultController", "signal", Get) => 0,
        ("WritableStreamDefaultController", "error", Method) => 0,
        // TransformStream
        ("TransformStream", "constructor", Construct) => 0,
        ("TransformStream", "readable", Get) => 0,
        ("TransformStream", "writable", Get) => 0,
        // TransformStreamDefaultController
        ("TransformStreamDefaultController", "desiredSize", Get) => 0,
        ("TransformStreamDefaultController", "enqueue", Method) => 0,
        ("TransformStreamDefaultController", "error", Method) => 0,
        ("TransformStreamDefaultController", "terminate", Method) => 0,
        // Queuing strategies
        ("ByteLengthQueuingStrategy" | "CountQueuingStrategy", "constructor", Construct) => 1,
        ("ByteLengthQueuingStrategy" | "CountQueuingStrategy", "highWaterMark" | "size", Get) => 0,
        // Builtin transform streams
        ("TextEncoderStream", "constructor", Construct) => 0,
        ("TextEncoderStream", "encoding" | "readable" | "writable", Get) => 0,
        ("TextDecoderStream", "constructor", Construct) => 0,
        (
            "TextDecoderStream",
            "encoding" | "fatal" | "ignoreBOM" | "readable" | "writable",
            Get,
        ) => 0,
        ("CompressionStream" | "DecompressionStream", "constructor", Construct) => 1,
        ("CompressionStream" | "DecompressionStream", "readable" | "writable", Get) => 0,
        // Blob / Response / Request stream integration
        ("Blob", "stream", Method) => 0,
        ("Response" | "Request", "body" | "bodyUsed", Get) => 0,
        (
            "Response" | "Request",
            "clone" | "arrayBuffer" | "bytes" | "text" | "json" | "blob" | "formData",
            Method,
        ) => 0,
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enter(
    session: &mut Session,
    ctx: &mut ScriptCtx,
    owner: &str,
    member: &str,
    action: Action,
    receiver: u64,
    receiver_val: u64,
    is_construct: bool,
    args: &[u64],
) -> bool {
    let _ = receiver_val;
    match (owner, member, action) {
        ("ReadableStream", _, _)
        | ("ReadableStreamDefaultReader", _, _)
        | ("ReadableStreamDefaultController", _, _)
        | ("ReadableStreamBYOBReader", _, _)
        | ("ReadableByteStreamController", _, _)
        | ("ReadableStreamBYOBRequest", _, _) => {
            if owner == "ReadableStream" && matches!(member, "pipeTo" | "pipeThrough") {
                pipe::enter(session, ctx, member, receiver, args)
            } else {
                readable::enter(session, ctx, owner, member, is_construct, receiver, args)
            }
        }
        ("WritableStream", _, _)
        | ("WritableStreamDefaultWriter", _, _)
        | ("WritableStreamDefaultController", _, _) => {
            writable::enter(session, ctx, owner, member, is_construct, receiver, args)
        }
        ("TransformStream", _, _)
        | ("TransformStreamDefaultController", _, _)
        | ("ByteLengthQueuingStrategy", _, _)
        | ("CountQueuingStrategy", _, _) => {
            transform::enter(session, ctx, owner, member, is_construct, receiver, args)
        }
        ("TextEncoderStream", _, _)
        | ("TextDecoderStream", _, _)
        | ("CompressionStream", _, _)
        | ("DecompressionStream", _, _)
        | ("Blob", "stream", _)
        | ("Response" | "Request", _, _) => {
            builtin::enter(session, ctx, owner, member, is_construct, receiver, args)
        }
        _ => false,
    }
}

pub(crate) fn new_type_error(session: &mut Session, ctx: &mut ScriptCtx, msg: &str) -> u64 {
    let id = session.allocate_id();
    ctx.new_type_error(id, msg);
    id
}

pub(crate) fn is_js_callable(ty: JsType) -> bool {
    ty == JsType::Function
}

/// Queue a microtask reaction that resolves/rejects with `value_id` cleanly.
pub(crate) fn add_reaction(
    session: &mut Session,
    realm: u32,
    f: impl FnOnce(&mut Session, &mut ScriptCtx, u64) + 'static,
) -> u64 {
    let id = session.allocate_id();
    session.script.add_reaction(id, realm, Box::new(f));
    id
}

pub(crate) fn add_callback(
    session: &mut Session,
    realm: u32,
    f: impl Fn(&mut Session, &mut ScriptCtx, u64, &[u64]) + 'static,
) -> u64 {
    let id = session.allocate_id();
    session.script.add_callback(id, realm, Box::new(f));
    id
}
