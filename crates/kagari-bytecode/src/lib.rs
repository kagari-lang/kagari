//! Compact bytecode words, verified executable records and the portable artifact codec.
//!
//! Decoding word streams and wire records does not grant execution authority.
//! Only independent verification seals a complete executable contract.

pub mod artifact;
mod catalog;
pub mod disassembly;
pub mod edit;
pub mod evidence;
pub mod native;
pub mod patch;
pub mod program;
pub mod source_package;
pub mod verify;
pub mod wire;
pub mod word;
