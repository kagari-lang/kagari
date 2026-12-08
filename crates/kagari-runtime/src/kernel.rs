//! Internal compact interpreter kernel. Public loading still uses the legacy runtime.

// Until the RE03 cutover, external reachability is exercised by kernel tests only.
#![cfg_attr(not(test), allow(dead_code))]

mod api;
mod code;
mod heap;
mod host;
mod native;
mod scalar;
mod task;
mod vm;
