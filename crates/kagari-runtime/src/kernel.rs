//! Compact execution kernel. Legacy entrypoints remain active until the cutover.

// Most kernel capabilities are still private until the RE03 cutover.
#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod aot;
pub(crate) mod api;
pub(crate) mod bundled;
pub(crate) mod code;
pub(crate) mod heap;
pub(crate) mod host;
pub(crate) mod native;
pub(crate) mod scalar;
mod task;
pub(crate) mod vm;
