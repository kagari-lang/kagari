//! Verified executable linking, actor-local execution, and checked embedding.

// Recursive application/type witnesses need deeper Send/Sync evaluation on the
// pinned Miri compiler. This is a compiler limit, independent of execution depth.
#![recursion_limit = "256"]

#[cfg(test)]
extern crate self as kagari_runtime;

#[macro_use]
mod call_arities;

mod api;
mod code;
pub mod compact;
#[cfg(feature = "debugger")]
pub mod debugger;
pub mod error;
mod heap;
pub mod host;
#[cfg(feature = "jit-dump")]
mod jit_metrics;
pub mod native;
mod scalar;
mod task;
mod vm;
