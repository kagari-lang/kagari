//! Internal compact interpreter kernel. Public loading still uses the legacy runtime.

// Until the RE03 cutover, external reachability is exercised by kernel tests only.
#![cfg_attr(not(test), allow(dead_code))]

mod code;
mod heap;
mod host;
mod task;
mod vm;
