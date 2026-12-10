//! Ordinary Compact Native bindings; no legacy dispatch or runtime capability.

pub(super) mod array;
pub(crate) mod binding;
pub(super) mod collection;
pub(crate) mod generic;
pub(super) mod reduction;
pub(super) mod task;

pub mod bundled;
pub mod managed;
pub mod payload;
