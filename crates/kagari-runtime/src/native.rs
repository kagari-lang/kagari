//! Ordinary Compact Native bindings; no legacy dispatch or runtime capability.

pub(super) mod array;
pub(crate) mod binding;
pub(super) mod task;

pub mod bundled;
pub mod managed;
pub mod payload;
pub mod provider;
pub mod shared;
