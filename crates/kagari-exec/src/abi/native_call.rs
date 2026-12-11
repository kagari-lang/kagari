//! Status codes for the Compact machine-code entry and helper ABI.

/// The execution policy shared by Runtime and every native-code producer.
pub const EXECUTION_CANCELLATION: bool = cfg!(feature = "cancellation");

pub const JIT_STATUS_OK: i32 = 0;
pub const JIT_STATUS_INVALID_RUNTIME: i32 = 3;
pub const JIT_STATUS_ENGINE_FAULT: i32 = 5;
pub const JIT_STATUS_CANCELLED: i32 = 6;
