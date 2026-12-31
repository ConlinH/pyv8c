//! Generic Rust side of the pull-step ScriptOp bridge (`src/abi/script_ops.h`).
//! Rust owns all ValueIds, queues, continuations, and lifetime tracking; C++
//! only stores live V8 locals in the owning Context's `ValueKey()` Map.
use crate::bridge::effects::Output as Effect;
use crate::runtime::session::Session;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;

pub(crate) const FB_OK: u32 = 1 << 0;
pub(crate) const FB_DETACHED: u32 = 1 << 1;
#[allow(dead_code)]
pub(crate) const FB_SHARED: u32 = 1 << 2;
#[allow(dead_code)]
pub(crate) const FB_RESIZABLE: u32 = 1 << 3;
#[allow(dead_code)]
pub(crate) const FB_ARRAY: u32 = 1 << 4;
#[allow(dead_code)]
pub(crate) const FB_PROMISE_SHIFT: u32 = 5;
#[allow(dead_code)]
pub(crate) const FB_HAS_HANDLER: u32 = 1 << 7;
#[allow(dead_code)]
pub(crate) const FB_CTOR: u32 = 1 << 8;
pub(crate) const ABSENT: u32 = u32::MAX;

#[repr(u32)]
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum JsType {
    #[default]
    Undefined = 0,
    Null = 1,
    Boolean = 2,
    Number = 3,
    String = 4,
    Symbol = 5,
    Object = 6,
    Function = 7,
    Promise = 8,
    ArrayBuffer = 9,
    View = 10,
    Native = 11,
    Error = 12,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ViewKind {
    DataView = 0,
    Int8 = 1,
    #[default]
    Uint8 = 2,
    Uint8Clamped = 3,
    Int16 = 4,
    Uint16 = 5,
    Int32 = 6,
    Uint32 = 7,
    Float32 = 8,
    Float64 = 9,
    BigInt64 = 10,
    BigUint64 = 11,
}

impl ViewKind {
    pub(crate) fn element_size(self) -> usize {
        match self {
            Self::DataView | Self::Int8 | Self::Uint8 | Self::Uint8Clamped => 1,
            Self::Int16 | Self::Uint16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Float64 | Self::BigInt64 | Self::BigUint64 => 8,
        }
    }

    pub(crate) fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::DataView,
            1 => Self::Int8,
            2 => Self::Uint8,
            3 => Self::Uint8Clamped,
            4 => Self::Int16,
            5 => Self::Uint16,
            6 => Self::Int32,
            7 => Self::Uint32,
            8 => Self::Float32,
            9 => Self::Float64,
            10 => Self::BigInt64,
            11 => Self::BigUint64,
            _ => Self::Uint8,
        }
    }
}

#[repr(u32)]
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ScriptOpKind {
    #[default]
    Done = 0,
    ReturnValue = 1,
    ReturnBind = 2,
    ThrowValue = 3,
    ThrowTypeError = 4,
    ThrowRangeError = 5,
    ThrowDomException = 6,
    DropValue = 7,
    PinThis = 8,
    WrapNative = 9,
    InspectValue = 10,
    GetProperty = 11,
    Call = 12,
    ToNumber = 13,
    ToBoolean = 14,
    ToString = 15,
    NewPrimitive = 16,
    NewReadResult = 17,
    NewPairArray = 18,
    NewFunction = 19,
    NewAsyncIter = 20,
    ReadBytes = 21,
    CopyToView = 22,
    TransferView = 23,
    NewPromise = 24,
    ResolvePromise = 25,
    RejectPromise = 26,
    MarkHandled = 27,
    AdoptPromise = 28,
    ThenPromise = 29,
    ReadInternal = 30,
    StoreInternal = 31,
    TriggerEffect = 32,
    RegisterResolver = 33,
    UnregisterResolver = 34,
    SameValue = 35,
    NewObject = 36,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ScriptStep {
    pub(crate) op: ScriptOpKind,
    pub(crate) brand: u32,
    pub(crate) flags: u32,
    pub(crate) reserved: u32,
    pub(crate) id0: u64,
    pub(crate) id1: u64,
    pub(crate) id2: u64,
    pub(crate) number: f64,
    pub(crate) data: *const c_void,
    pub(crate) len: usize,
}

impl Default for ScriptStep {
    fn default() -> Self {
        Self {
            op: ScriptOpKind::Done,
            brand: 0,
            flags: 0,
            reserved: 0,
            id0: 0,
            id1: 0,
            id2: 0,
            number: 0.0,
            data: std::ptr::null(),
            len: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ScriptFeedback {
    pub(crate) js_type: JsType,
    pub(crate) flags: u32,
    pub(crate) view_kind: u32,
    pub(crate) reserved: u32,
    pub(crate) id: u64,
    pub(crate) byte_len: usize,
    pub(crate) byte_offset: usize,
    pub(crate) number: f64,
    pub(crate) data: *const c_void,
    pub(crate) len: usize,
}

impl Default for ScriptFeedback {
    fn default() -> Self {
        Self {
            js_type: JsType::Undefined,
            flags: 0,
            view_kind: 0,
            reserved: 0,
            id: 0,
            byte_len: 0,
            byte_offset: 0,
            number: 0.0,
            data: std::ptr::null(),
            len: 0,
        }
    }
}

const _: () = assert!(
    size_of::<ScriptStep>() == 64
        && std::mem::offset_of!(ScriptStep, id0) == 16
        && std::mem::offset_of!(ScriptStep, data) == 48
        && size_of::<ScriptFeedback>() == 64
        && std::mem::offset_of!(ScriptFeedback, id) == 16
        && std::mem::offset_of!(ScriptFeedback, data) == 48
);

impl ScriptFeedback {
    pub(crate) fn ok(&self) -> bool {
        self.flags & FB_OK != 0
    }
    pub(crate) fn detached(&self) -> bool {
        self.flags & FB_DETACHED != 0
    }
    #[allow(dead_code)]
    pub(crate) fn shared(&self) -> bool {
        self.flags & FB_SHARED != 0
    }
    #[allow(dead_code)]
    pub(crate) fn resizable(&self) -> bool {
        self.flags & FB_RESIZABLE != 0
    }
    #[allow(dead_code)]
    pub(crate) fn promise_state(&self) -> u32 {
        (self.flags >> FB_PROMISE_SHIFT) & 3
    }
    #[allow(dead_code)]
    pub(crate) fn is_ctor(&self) -> bool {
        self.flags & FB_CTOR != 0
    }
    pub(crate) fn flag_bool(&self) -> bool {
        self.reserved != 0
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        if self.len == 0 || self.data.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.data.cast::<u8>(), self.len) }
        }
    }
    pub(crate) fn utf16(&self) -> &[u16] {
        if self.len == 0 || self.data.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.data.cast::<u16>(), self.len) }
        }
    }
}

pub(crate) type Cont = Box<dyn FnOnce(&mut Session, &mut ScriptCtx, &ScriptFeedback)>;
pub(crate) type ReactionFn = Box<dyn FnOnce(&mut Session, &mut ScriptCtx, u64)>;
pub(crate) type CallbackFn = Box<dyn Fn(&mut Session, &mut ScriptCtx, u64, &[u64])>;

#[derive(Default)]
pub(crate) enum Payload {
    #[default]
    None,
    Bytes(Vec<u8>),
    Utf16(Vec<u16>),
    Ids(Vec<u64>),
}

pub(crate) struct QueuedStep {
    pub(crate) step: ScriptStep,
    pub(crate) payload: Payload,
    pub(crate) cont: Option<Cont>,
}

/// Per-invocation pull-step execution context. All Rust closures run between
/// V8 steps with full `&mut Session` access and no borrows held across V8.
pub(crate) struct ScriptCtx {
    pub(crate) realm: u32,
    queue: VecDeque<QueuedStep>,
    active_payload: Payload,
    pending_cont: Option<Cont>,
    was_drop: bool,
    pub(crate) temp_drops: Vec<u64>,
    pub(crate) terminal: Option<(ScriptStep, Payload)>,
}

impl ScriptCtx {
    pub(crate) fn new(realm: u32) -> Self {
        Self {
            realm,
            queue: VecDeque::new(),
            active_payload: Payload::None,
            pending_cont: None,
            was_drop: false,
            temp_drops: Vec::new(),
            terminal: None,
        }
    }

    pub(crate) fn push(&mut self, step: ScriptStep) {
        self.queue.push_back(QueuedStep {
            step,
            payload: Payload::None,
            cont: None,
        });
    }

    pub(crate) fn push_with(&mut self, step: ScriptStep, payload: Payload) {
        self.queue.push_back(QueuedStep {
            step,
            payload,
            cont: None,
        });
    }

    pub(crate) fn push_then(&mut self, step: ScriptStep, cont: Cont) {
        self.queue.push_back(QueuedStep {
            step,
            payload: Payload::None,
            cont: Some(cont),
        });
    }

    pub(crate) fn push_with_then(&mut self, step: ScriptStep, payload: Payload, cont: Cont) {
        self.queue.push_back(QueuedStep {
            step,
            payload,
            cont: Some(cont),
        });
    }

    pub(crate) fn drop_later(&mut self, id: u64) {
        if id != 0 {
            self.temp_drops.push(id);
        }
    }

    pub(crate) fn keep(&mut self, id: u64) {
        if id != 0 {
            self.temp_drops.retain(|&x| x != id);
        }
    }

    #[allow(dead_code)]
    pub(crate) fn drop_now(&mut self, id: u64) {
        if id != 0 {
            self.push(ScriptStep {
                op: ScriptOpKind::DropValue,
                id0: id,
                ..Default::default()
            });
        }
    }

    pub(crate) fn done(&mut self) {
        self.terminal = Some((ScriptStep::default(), Payload::None));
    }

    pub(crate) fn ret_val(&mut self, id: u64) {
        self.terminal = Some((
            ScriptStep {
                op: ScriptOpKind::ReturnValue,
                id0: id,
                ..Default::default()
            },
            Payload::None,
        ));
    }

    pub(crate) fn ret_bind(&mut self, handle: u64, brand: u32) {
        self.terminal = Some((
            ScriptStep {
                op: ScriptOpKind::ReturnBind,
                id0: handle,
                brand,
                ..Default::default()
            },
            Payload::None,
        ));
    }

    pub(crate) fn throw_val(&mut self, id: u64) {
        self.terminal = Some((
            ScriptStep {
                op: ScriptOpKind::ThrowValue,
                id0: id,
                ..Default::default()
            },
            Payload::None,
        ));
    }

    pub(crate) fn throw_type_error(&mut self, msg: impl Into<String>) {
        let bytes = msg.into().into_bytes();
        self.terminal = Some((
            ScriptStep {
                op: ScriptOpKind::ThrowTypeError,
                ..Default::default()
            },
            Payload::Bytes(bytes),
        ));
    }

    pub(crate) fn throw_range_error(&mut self, msg: impl Into<String>) {
        let bytes = msg.into().into_bytes();
        self.terminal = Some((
            ScriptStep {
                op: ScriptOpKind::ThrowRangeError,
                ..Default::default()
            },
            Payload::Bytes(bytes),
        ));
    }

    pub(crate) fn throw_dom_exception(&mut self, brand: u32, handle: u64) {
        self.terminal = Some((
            ScriptStep {
                op: ScriptOpKind::ThrowDomException,
                brand,
                id0: handle,
                ..Default::default()
            },
            Payload::None,
        ));
    }

    pub(crate) fn new_undefined(&mut self, id: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::NewPrimitive,
            brand: 0,
            id0: id,
            ..Default::default()
        });
    }

    pub(crate) fn new_null(&mut self, id: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::NewPrimitive,
            brand: 1,
            id0: id,
            ..Default::default()
        });
    }

    pub(crate) fn new_bool(&mut self, id: u64, value: bool) {
        self.push(ScriptStep {
            op: ScriptOpKind::NewPrimitive,
            brand: 2,
            flags: u32::from(value),
            id0: id,
            ..Default::default()
        });
    }

    pub(crate) fn new_number(&mut self, id: u64, value: f64) {
        self.push(ScriptStep {
            op: ScriptOpKind::NewPrimitive,
            brand: 3,
            number: value,
            id0: id,
            ..Default::default()
        });
    }

    pub(crate) fn new_utf8(&mut self, id: u64, text: impl Into<String>) {
        self.push_with(
            ScriptStep {
                op: ScriptOpKind::NewPrimitive,
                brand: 4,
                id0: id,
                ..Default::default()
            },
            Payload::Bytes(text.into().into_bytes()),
        );
    }

    pub(crate) fn new_utf16(&mut self, id: u64, units: Vec<u16>) {
        self.push_with(
            ScriptStep {
                op: ScriptOpKind::NewPrimitive,
                brand: 5,
                id0: id,
                ..Default::default()
            },
            Payload::Utf16(units),
        );
    }

    pub(crate) fn new_uint8_array(&mut self, id: u64, bytes: Vec<u8>) {
        self.push_with(
            ScriptStep {
                op: ScriptOpKind::NewPrimitive,
                brand: 6,
                id0: id,
                ..Default::default()
            },
            Payload::Bytes(bytes),
        );
    }

    pub(crate) fn new_type_error(&mut self, id: u64, msg: impl Into<String>) {
        self.push_with(
            ScriptStep {
                op: ScriptOpKind::NewPrimitive,
                brand: 7,
                id0: id,
                ..Default::default()
            },
            Payload::Bytes(msg.into().into_bytes()),
        );
    }

    pub(crate) fn new_range_error(&mut self, id: u64, msg: impl Into<String>) {
        self.push_with(
            ScriptStep {
                op: ScriptOpKind::NewPrimitive,
                brand: 8,
                id0: id,
                ..Default::default()
            },
            Payload::Bytes(msg.into().into_bytes()),
        );
    }

    pub(crate) fn parse_json(&mut self, id: u64, json: impl Into<String>, cont: Cont) {
        self.push_with_then(
            ScriptStep {
                op: ScriptOpKind::NewPrimitive,
                brand: 9,
                id0: id,
                ..Default::default()
            },
            Payload::Bytes(json.into().into_bytes()),
            cont,
        );
    }

    #[allow(dead_code)]
    pub(crate) fn new_object(&mut self, id: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::NewObject,
            id0: id,
            ..Default::default()
        });
    }

    pub(crate) fn new_read_result(&mut self, dst: u64, value: u64, done: bool) {
        self.push(ScriptStep {
            op: ScriptOpKind::NewReadResult,
            flags: u32::from(done),
            id0: dst,
            id1: value,
            ..Default::default()
        });
    }

    pub(crate) fn new_pair_array(&mut self, dst: u64, a: u64, b: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::NewPairArray,
            id0: dst,
            id1: a,
            id2: b,
            ..Default::default()
        });
    }

    pub(crate) fn wrap_native(&mut self, dst: u64, handle: u64, brand: u32) {
        self.push(ScriptStep {
            op: ScriptOpKind::WrapNative,
            brand,
            id0: dst,
            id1: handle,
            ..Default::default()
        });
    }

    pub(crate) fn new_promise(&mut self, promise_id: u64, resolver_id: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::NewPromise,
            id0: promise_id,
            id1: resolver_id,
            ..Default::default()
        });
    }

    pub(crate) fn resolve_promise(&mut self, resolver_id: u64, value_id: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::ResolvePromise,
            id0: resolver_id,
            id1: value_id,
            ..Default::default()
        });
    }

    pub(crate) fn reject_promise(&mut self, resolver_id: u64, reason_id: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::RejectPromise,
            id0: resolver_id,
            id1: reason_id,
            ..Default::default()
        });
    }

    pub(crate) fn mark_handled(&mut self, promise_id: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::MarkHandled,
            id0: promise_id,
            ..Default::default()
        });
    }

    pub(crate) fn adopt_promise(&mut self, dst: u64, value_id: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::AdoptPromise,
            id0: dst,
            id1: value_id,
            ..Default::default()
        });
    }

    pub(crate) fn then_promise(
        &mut self,
        promise_id: u64,
        on_ok: u64,
        on_err: u64,
        mark_handled: bool,
    ) {
        self.push(ScriptStep {
            op: ScriptOpKind::ThenPromise,
            flags: u32::from(mark_handled),
            id0: promise_id,
            id1: on_ok,
            id2: on_err,
            ..Default::default()
        });
    }

    pub(crate) fn new_function(
        &mut self,
        dst: u64,
        callback_id: u64,
        length: u32,
        name: &str,
        returns_promise: bool,
    ) {
        self.push_with(
            ScriptStep {
                op: ScriptOpKind::NewFunction,
                brand: length,
                flags: u32::from(returns_promise),
                id0: dst,
                id1: callback_id,
                ..Default::default()
            },
            Payload::Bytes(name.as_bytes().to_vec()),
        );
    }

    pub(crate) fn new_async_iter(&mut self, dst: u64, next_cb: u64, return_cb: u64, tag: &str) {
        self.push_with(
            ScriptStep {
                op: ScriptOpKind::NewAsyncIter,
                id0: dst,
                id1: next_cb,
                id2: return_cb,
                ..Default::default()
            },
            Payload::Bytes(tag.as_bytes().to_vec()),
        );
    }

    pub(crate) fn read_internal(&mut self, obj_val: u64, dst: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::ReadInternal,
            id0: obj_val,
            id1: dst,
            ..Default::default()
        });
    }

    pub(crate) fn store_internal(&mut self, obj_val: u64, src: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::StoreInternal,
            id0: obj_val,
            id1: src,
            ..Default::default()
        });
    }

    pub(crate) fn trigger_effect(&mut self, signal_handle: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::TriggerEffect,
            id0: signal_handle,
            ..Default::default()
        });
    }

    pub(crate) fn register_resolver(&mut self, resolver_id: u64, ticket: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::RegisterResolver,
            id0: resolver_id,
            id1: ticket,
            ..Default::default()
        });
    }

    pub(crate) fn unregister_resolver(&mut self, ticket: u64) {
        self.push(ScriptStep {
            op: ScriptOpKind::UnregisterResolver,
            id1: ticket,
            ..Default::default()
        });
    }

    pub(crate) fn inspect(&mut self, id: u64, expected_brand: u32, cont: Cont) {
        self.push_then(
            ScriptStep {
                op: ScriptOpKind::InspectValue,
                brand: expected_brand,
                id0: id,
                ..Default::default()
            },
            cont,
        );
    }

    pub(crate) fn get_prop(&mut self, obj_id: u64, dst: u64, name: &str, cont: Cont) {
        self.push_with_then(
            ScriptStep {
                op: ScriptOpKind::GetProperty,
                id0: obj_id,
                id1: dst,
                ..Default::default()
            },
            Payload::Bytes(name.as_bytes().to_vec()),
            cont,
        );
    }

    pub(crate) fn call(&mut self, fn_id: u64, this_id: u64, dst: u64, args: Vec<u64>, cont: Cont) {
        self.push_with_then(
            ScriptStep {
                op: ScriptOpKind::Call,
                id0: fn_id,
                id1: this_id,
                id2: dst,
                ..Default::default()
            },
            Payload::Ids(args),
            cont,
        );
    }

    #[allow(clippy::wrong_self_convention)]
    pub(crate) fn to_number(&mut self, src: u64, err_dst: u64, cont: Cont) {
        self.push_then(
            ScriptStep {
                op: ScriptOpKind::ToNumber,
                id0: src,
                id2: err_dst,
                ..Default::default()
            },
            cont,
        );
    }

    #[allow(clippy::wrong_self_convention)]
    pub(crate) fn to_boolean(&mut self, src: u64, cont: Cont) {
        self.push_then(
            ScriptStep {
                op: ScriptOpKind::ToBoolean,
                id0: src,
                ..Default::default()
            },
            cont,
        );
    }

    #[allow(clippy::wrong_self_convention)]
    pub(crate) fn to_string(&mut self, src: u64, err_dst: u64, cont: Cont) {
        self.push_then(
            ScriptStep {
                op: ScriptOpKind::ToString,
                id0: src,
                id2: err_dst,
                ..Default::default()
            },
            cont,
        );
    }

    pub(crate) fn read_bytes(&mut self, src: u64, cont: Cont) {
        self.push_then(
            ScriptStep {
                op: ScriptOpKind::ReadBytes,
                id0: src,
                ..Default::default()
            },
            cont,
        );
    }

    pub(crate) fn copy_to_view(&mut self, dst_view: u64, offset: u64, bytes: Vec<u8>, cont: Cont) {
        self.push_with_then(
            ScriptStep {
                op: ScriptOpKind::CopyToView,
                id0: dst_view,
                id1: offset,
                ..Default::default()
            },
            Payload::Bytes(bytes),
            cont,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn transfer_view(
        &mut self,
        src_view: u64,
        dst_val: u64,
        slice_offset: u32,
        slice_len: usize,
        target_kind: u32,
        override_bytes: Option<Vec<u8>>,
        cont: Cont,
    ) {
        let (flags, payload) = match override_bytes {
            Some(bytes) => (1, Payload::Bytes(bytes)),
            None => (0, Payload::None),
        };
        let step = ScriptStep {
            op: ScriptOpKind::TransferView,
            brand: slice_offset,
            flags,
            id0: src_view,
            id1: dst_val,
            id2: u64::from(target_kind),
            len: slice_len,
            ..Default::default()
        };
        self.push_with_then(step, payload, cont);
    }
}

struct ReactionEntry {
    realm: u32,
    handler: ReactionFn,
}

struct CallbackEntry {
    realm: u32,
    handler: CallbackFn,
}

#[derive(Default)]
pub(crate) struct ScriptEngine {
    runs: HashMap<u64, ScriptCtx>,
    reactions: HashMap<u64, ReactionEntry>,
    callbacks: HashMap<u64, CallbackEntry>,
    pending_drops: HashMap<u32, Vec<u64>>,
    value_refs: HashMap<u64, u32>,
    pending_effect: Option<Effect>,
}

impl ScriptEngine {
    pub(crate) fn add_ref(&mut self, id: u64) {
        if id == 0 {
            return;
        }
        self.value_refs
            .entry(id)
            .and_modify(|n| *n = n.saturating_add(1))
            .or_insert(2);
    }

    fn release_ref(&mut self, id: u64) -> bool {
        if let Some(n) = self.value_refs.get_mut(&id) {
            if *n > 1 {
                *n -= 1;
                return false;
            }
            self.value_refs.remove(&id);
        }
        true
    }

    pub(crate) fn queue_drop(&mut self, realm: u32, value_id: u64) {
        if value_id != 0 {
            self.pending_drops.entry(realm).or_default().push(value_id);
        }
    }

    pub(crate) fn add_reaction(&mut self, id: u64, realm: u32, handler: ReactionFn) {
        self.reactions.insert(id, ReactionEntry { realm, handler });
    }

    pub(crate) fn add_callback(&mut self, id: u64, realm: u32, handler: CallbackFn) {
        self.callbacks.insert(id, CallbackEntry { realm, handler });
    }

    pub(crate) fn remove_callback(&mut self, id: u64) {
        self.callbacks.remove(&id);
    }

    pub(crate) fn retire(&mut self, realm: u32) {
        self.runs.retain(|_, ctx| ctx.realm != realm);
        self.reactions.retain(|_, entry| entry.realm != realm);
        self.callbacks.retain(|_, entry| entry.realm != realm);
        self.pending_drops.remove(&realm);
    }

    fn bind_payload(step: &mut ScriptStep, payload: &Payload) {
        match payload {
            Payload::None => {}
            Payload::Bytes(b) => {
                step.data = if b.is_empty() {
                    std::ptr::null()
                } else {
                    b.as_ptr().cast()
                };
                step.len = b.len();
            }
            Payload::Utf16(u) => {
                step.data = if u.is_empty() {
                    std::ptr::null()
                } else {
                    u.as_ptr().cast()
                };
                step.len = u.len();
            }
            Payload::Ids(ids) => {
                step.data = if ids.is_empty() {
                    std::ptr::null()
                } else {
                    ids.as_ptr().cast()
                };
                step.len = ids.len();
            }
        }
    }
}

pub(crate) fn start_run(session: &mut Session, ctx: ScriptCtx) -> u64 {
    let run_id = session.allocate_id();
    session.script.runs.insert(run_id, ctx);
    run_id
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_alloc(
    session: *mut Session,
    count: u32,
    out_ids: *mut u64,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    if count > 0 && out_ids.is_null() {
        return false;
    }
    for i in 0..count as usize {
        unsafe { out_ids.add(i).write(session.allocate_id()) };
    }
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_enter(
    session: *mut Session,
    slot: u32,
    realm: u32,
    receiver: u64,
    receiver_val: u64,
    is_construct: bool,
    args: *const u64,
    arg_count: u32,
    run_id: *mut u64,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    if run_id.is_null() {
        return false;
    }
    let slice = if arg_count == 0 || args.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(args, arg_count as usize) }
    };
    let Some(call) = session.plan.calls.get(slot as usize).copied() else {
        return false;
    };
    let row = &session.plan.slots[slot as usize];
    let owner = session
        .plan
        .name(session.plan.interfaces[row.owner as usize].name)
        .to_owned();
    let member = session.plan.name(row.member).to_owned();
    let mut ctx = ScriptCtx::new(realm);
    ctx.drop_later(receiver_val);
    for &id in slice {
        ctx.drop_later(id);
    }
    let handled = if crate::api::dom::traversal::signature(&owner, &member, call.action).is_some() {
        if !matches!(owner.as_str(), "Window")
            && !is_construct
            && !crate::bridge::dispatch::bindings_receiver(session, slot, receiver, false)
        {
            ctx.throw_type_error("Illegal invocation");
            true
        } else {
            crate::api::dom::traversal::enter(
                session,
                &mut ctx,
                &owner,
                &member,
                call.action,
                receiver,
                receiver_val,
                slice,
            )
        }
    } else {
        crate::api::streams::enter(
            session,
            &mut ctx,
            &owner,
            &member,
            call.action,
            receiver,
            receiver_val,
            is_construct,
            slice,
        )
    };
    if !handled {
        return false;
    }
    let id = start_run(session, ctx);
    unsafe { run_id.write(id) };
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_reaction(
    session: *mut Session,
    realm: u32,
    reaction_id: u64,
    _is_reject: bool,
    value_id: u64,
    run_id: *mut u64,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    if run_id.is_null() {
        return false;
    }
    let Some(entry) = session.script.reactions.remove(&reaction_id) else {
        return false;
    };
    let mut ctx = ScriptCtx::new(realm);
    ctx.drop_later(value_id);
    (entry.handler)(session, &mut ctx, value_id);
    let id = start_run(session, ctx);
    unsafe { run_id.write(id) };
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_callback(
    session: *mut Session,
    realm: u32,
    callback_id: u64,
    this_id: u64,
    args: *const u64,
    arg_count: u32,
    run_id: *mut u64,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    if run_id.is_null() {
        return false;
    }
    let slice = if arg_count == 0 || args.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(args, arg_count as usize) }
    };
    let Some(entry) = session.script.callbacks.remove(&callback_id) else {
        return false;
    };
    let mut ctx = ScriptCtx::new(realm);
    ctx.drop_later(this_id);
    for &id in slice {
        ctx.drop_later(id);
    }
    (entry.handler)(session, &mut ctx, this_id, slice);
    // Keep callback registered unless retired/removed explicitly.
    session.script.callbacks.entry(callback_id).or_insert(entry);
    let id = start_run(session, ctx);
    unsafe { run_id.write(id) };
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_step(
    session: *mut Session,
    run_id: u64,
    feedback: *const ScriptFeedback,
    out_step: *mut ScriptStep,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    if out_step.is_null() {
        return false;
    }
    let fb = if feedback.is_null() {
        ScriptFeedback::default()
    } else {
        unsafe { *feedback }
    };
    let Some(mut ctx) = session.script.runs.remove(&run_id) else {
        return false;
    };
    ctx.active_payload = Payload::None;
    if !ctx.was_drop
        && let Some(cont) = ctx.pending_cont.take()
    {
        cont(session, &mut ctx, &fb);
    }
    ctx.was_drop = false;

    if let Some(next) = ctx.queue.pop_front() {
        let mut step = next.step;
        ctx.active_payload = next.payload;
        ScriptEngine::bind_payload(&mut step, &ctx.active_payload);
        ctx.pending_cont = next.cont;
        unsafe { out_step.write(step) };
        session.script.runs.insert(run_id, ctx);
        return true;
    }

    // Flush queued temp drops and GC-collected drops before returning.
    if let Some((ref mut step, _)) = ctx.terminal
        && matches!(
            step.op,
            ScriptOpKind::ReturnValue | ScriptOpKind::ThrowValue
        )
        && step.id0 != 0
        && ctx.temp_drops.contains(&step.id0)
    {
        let target = step.id0;
        ctx.temp_drops.retain(|&x| x != target);
        if session.script.release_ref(target) {
            step.flags |= 1;
        }
    }
    while let Some(id) = ctx.temp_drops.pop() {
        if !session.script.release_ref(id) {
            continue;
        }
        ctx.was_drop = true;
        unsafe {
            out_step.write(ScriptStep {
                op: ScriptOpKind::DropValue,
                id0: id,
                ..Default::default()
            });
        }
        session.script.runs.insert(run_id, ctx);
        return true;
    }
    while let Some(id) = session
        .script
        .pending_drops
        .get_mut(&ctx.realm)
        .and_then(Vec::pop)
    {
        if !session.script.release_ref(id) {
            continue;
        }
        ctx.was_drop = true;
        unsafe {
            out_step.write(ScriptStep {
                op: ScriptOpKind::DropValue,
                id0: id,
                ..Default::default()
            });
        }
        session.script.runs.insert(run_id, ctx);
        return true;
    }

    let (mut step, payload) = ctx.terminal.take().unwrap_or_default();
    ctx.active_payload = payload;
    ScriptEngine::bind_payload(&mut step, &ctx.active_payload);
    unsafe { out_step.write(step) };
    session.script.runs.insert(run_id, ctx);
    true
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_end(session: *mut Session, run_id: u64) {
    if let Some(session) = unsafe { session.as_mut() } {
        session.script.runs.remove(&run_id);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_drop(session: *mut Session, realm: u32, value_id: u64) {
    if let Some(session) = unsafe { session.as_mut() } {
        session.script.queue_drop(realm, value_id);
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bindings_script_effect(
    session: *mut Session,
    signal_id: u64,
    out: *mut Effect,
) -> bool {
    let Some(session) = (unsafe { session.as_mut() }) else {
        return false;
    };
    if out.is_null() {
        return false;
    }
    let Some(effect) = crate::api::events::abort::abort_with_external_reason(session, signal_id)
    else {
        return false;
    };
    session.script.pending_effect = Some(effect);
    unsafe { out.write(effect) };
    true
}
