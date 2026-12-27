//! Typed values passed to native Web API services, independent of V8 and IDL archives.
use crate::{
    dom::tree::{Collection, NodeId},
    primitives::exception::DomException,
};

pub enum ResultValue {
    Null,
    Undefined,
    Node(NodeId),
    Collection(Collection),
    Implementation(NodeId),
    Text(String),
    Number(f64),
    Bool(bool),
    Throw(DomException),
}

/// Native input shapes. The linker must also find the matching IDL signature.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Param {
    String,
    UsvString,
    ScriptUrl,
    ScriptText,
    ScriptNullToEmpty,
    HtmlText,
    HtmlNullToEmpty,
    NullableString,
    Node,
    Element,
    Attr,
    NullableNode,
    NodesOrStrings,
    Strings,
    Boolean,
    Index,
    Long,
    OptionalLong,
    NullToEmpty,
    CreationOptions,
    CanvasOptions,
    ImportOptions,
    OptionalBool,
    OptionalIndex,
    OptionalIndexOrName,
    OptionalNullableString,
    OptionalNullToEmpty,
    DefaultFalse,
    OptionalText,
    OptionalString(&'static str),
    Enum(&'static str),
    BoolOptions {
        dictionary: &'static str,
        field: &'static str,
    },
}

pub enum Argument {
    Missing,
    Null,
    Text(String),
    Bool(bool),
    BoolField(bool),
    Node(NodeId),
    Index(u32),
}

impl Argument {
    pub fn text(&self) -> Option<&str> {
        if let Self::Text(s) = self {
            Some(s)
        } else {
            None
        }
    }
}
