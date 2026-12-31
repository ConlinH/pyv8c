//! Conversion is fixed by the linked signature. Each call receives a borrowed
//! snapshot only after all JS getters have finished. No JS or V8 handles here.
pub(crate) use crate::bridge::result::{self, DataReply};
pub(crate) use crate::reply;
pub(crate) use crate::runtime::session::Session;
pub(crate) use pyv8c_web::{
    Action, Object, primitives::binary::Blob, primitives::exception::DomException,
};
pub(crate) use result::Return;
use std::{ffi::c_void, slice};

#[derive(Clone, Copy)]
pub(crate) enum TypedArrayKind {
    Uint8,
    Uint8Clamped,
    Float32,
    Float64,
}

impl TypedArrayKind {
    pub(crate) fn idl_name(self) -> &'static str {
        match self {
            Self::Uint8 => "Uint8Array",
            Self::Uint8Clamped => "Uint8ClampedArray",
            Self::Float32 => "Float32Array",
            Self::Float64 => "Float64Array",
        }
    }
    pub(crate) fn input_tag(self) -> u32 {
        match self {
            Self::Uint8 => 1,
            Self::Uint8Clamped => 2,
            Self::Float32 => 3,
            Self::Float64 => 4,
        }
    }
}

// Trusted signatures describe domain inputs, not V8 argument positions.
// A ZIP can expose a member but cannot select arbitrary adapters or defaults.
#[derive(Clone, Copy)]
pub(crate) enum Input {
    Text,
    ByteString,
    ByteRecord,
    Short,
    ClampedShort,
    Double,
    Float,
    UnrestrictedDouble,
    EnforceRangeLong,
    Long,
    Unsigned,
    Json,
    Nullable(&'static Input),
    AsAny(&'static Input),
    SubsetDictionary(&'static str, &'static [(&'static str, Input)]),
    RequiredSubsetDictionary(&'static str, &'static [(&'static str, Input)]),
    Boolean,
    Integer,
    ClampedInteger,
    Overload(&'static Input),
    Overloads(&'static [Inputs]),
    FormValue,
    Optional(&'static Input, Option<&'static str>),
    Dictionary(&'static str, &'static [(&'static str, Input)]),
    Enum(&'static str, &'static [&'static str]),
    Sequence(&'static Input),
    Variadic(&'static Input),
    StringRecord,
    Union(&'static [Input]),
    Native(&'static str),
    NativeWithView(&'static str),
    Buffer,
    View,
    MutableView,
    TypedView(TypedArrayKind, bool),
    Span,
    WriteBack(&'static str, [&'static str; 2]),
    Callable,
    Callback(&'static str),
    UnsignedInteger,
    Serialize,
    Publish(Inputs),
    Object,
    ObjectFields(&'static [(&'static str, Input)]),
    AnyNull,
    ObservableArray(&'static Input),
    Promise,
}

pub(crate) type Inputs = &'static [Input];
pub(crate) enum Arg<'a> {
    Missing,
    ExplicitUndefined,
    Text(&'a [u16]),
    Bytes(&'a [u8]),
    Handle(u64),
    Number(f64),
    Boolean(bool),
    Group(usize),
    Enum(u64),
    Serialized(&'a [u8]),
}
#[repr(C)]
pub(crate) struct DataArg {
    tag: u32,
    size: u32,
    payload: u64,
    data: *const c_void,
}
#[derive(Default, Clone, Copy)]
#[repr(C)]
pub(crate) struct DataObject {
    pub(crate) handle: u64,
    pub(crate) brand: u32,
}
const _: () = assert!(size_of::<DataArg>() == 24 && size_of::<DataObject>() == 16);

impl DataArg {
    pub(crate) unsafe fn read(&self) -> Option<Arg<'_>> {
        let n = self.size as usize;
        if n != 0 && self.data.is_null() {
            return None;
        }
        Some(match self.tag {
            0 => {
                if self.payload == 0 {
                    Arg::Missing
                } else {
                    Arg::ExplicitUndefined
                }
            }
            1 => Arg::Text(if n == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(self.data.cast(), n) }
            }),
            2 => Arg::Bytes(if n == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(self.data.cast(), n) }
            }),
            3 => Arg::Handle(self.payload),
            4 => Arg::Number(f64::from_bits(self.payload)),
            5 => Arg::Boolean(self.payload != 0),
            6 => Arg::Group(self.payload.try_into().ok()?),
            7 => Arg::Enum(self.payload),
            8 => Arg::Serialized(if n == 0 {
                &[]
            } else {
                unsafe { slice::from_raw_parts(self.data.cast(), n) }
            }),
            _ => return None,
        })
    }
}

pub(crate) use crate::runtime::objects::publish;
