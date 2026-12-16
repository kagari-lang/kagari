//! Shared executable identities and contracts, independent of source analysis.

pub mod abi;
pub mod builtin_bridges;
pub mod call_contracts;
pub mod contracts;
pub mod declarations;
pub mod decode_limits;
pub mod effects;
pub mod exec_types;
pub mod exports;
pub mod heap;
pub mod host;
pub mod ids;
pub mod inline;
pub mod jit;
pub mod layout;
pub mod native_bundle;
pub mod native_import;
pub mod numeric_exec;
pub mod operations;
pub mod protocol_exec;
pub mod roots;
pub mod slots;
pub mod source;
pub mod statics;
pub mod type_wire;
pub mod updates;
