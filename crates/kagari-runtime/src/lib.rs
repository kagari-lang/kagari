//! Verified executable linking, actor-local execution, and checked embedding.

// Recursive application/type witnesses need deeper Send/Sync evaluation on the
// pinned Miri compiler. This is a compiler limit, independent of execution depth.
#![recursion_limit = "256"]

#[cfg(test)]
extern crate self as kagari_runtime;

mod aot;
mod api;
mod code;
pub mod compact;
#[doc(hidden)]
pub mod compact_aot;
pub mod error;
mod heap;
pub mod host;
pub mod native;
mod scalar;
mod task;
mod vm;
