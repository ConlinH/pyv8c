//! Native Web API capabilities. No engine handles, IDL archives or page state.
pub mod css;
pub mod dom;
pub mod graphics;
pub mod network;
pub mod primitives;
pub mod protocol;
pub mod runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Construct,
    Static,
    Get,
    Set,
    Method,
}

pub mod object;
pub use object::capabilities::capabilities;
pub use object::{Capability, Object, Value};
