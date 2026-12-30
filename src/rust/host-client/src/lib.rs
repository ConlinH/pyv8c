//! Host-side Rust client for the native engine. The final executable or
//! extension links the matching SDK; this crate does not import Python.
mod engine;
pub use engine::ProfileState;
mod idl;
pub use idl::{Idl, Member};
pub use pyv8c_logging::logging;
mod operation;
mod overrides;
mod owner;
mod platform;
#[path = "../../../abi/engine_resources.rs"]
mod resource_abi;
#[path = "../../../abi/task_wait.rs"]
mod task_wait_abi;

pub use operation::Operation;
pub use overrides::{Override, in_callback, scope_access};
pub use owner::{Error, InputSpec, LoadState, MouseButton, Owner};
#[cfg(feature = "navigation")]
pub use owner::{PageFetchBody, PageFetchSpec};
pub use platform::{initialize, shutdown};
#[cfg(feature = "navigation")]
pub use pyv8c_core::Session as Network;
