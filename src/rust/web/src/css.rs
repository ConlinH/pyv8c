//! CSS and layout semantic entry point.
//!
//! The implementation remains next to the document tree because style
//! invalidation and layout need the tree's private ownership model. This
//! facade gives callers a stable domain path without copying the style state.
pub use crate::dom::tree::style::*;
