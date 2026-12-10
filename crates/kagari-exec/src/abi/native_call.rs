//! Status codes for the Compact machine-code entry and helper ABI.

pub const JIT_STATUS_OK: i32 = 0;
pub const JIT_STATUS_INVALID_RUNTIME: i32 = 3;
pub const JIT_STATUS_ENGINE_FAULT: i32 = 5;
pub const JIT_STATUS_CANCELLED: i32 = 6;
