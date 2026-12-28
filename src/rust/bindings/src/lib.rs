//! Rust IDL linking and owner-local Web API bindings. See ../README.md.
mod api;
mod bridge;
mod diagnostics;
mod document;
mod linker;
mod overrides;
#[path = "../../../abi/engine_resources.rs"]
mod resource_abi;
mod runtime;
#[path = "../../../abi/task_wait.rs"]
pub(crate) mod task_wait_abi;
mod trace;
use bridge::reply;
pub use linker::coverage::{coverage, find};
use linker::model::{Arg, Call, Interface, Member, Plan, Slot, Target};
