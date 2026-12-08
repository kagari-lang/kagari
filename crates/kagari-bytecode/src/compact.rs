//! Compact bytecode architecture, separate from legacy bytecode.
//!
//! The [word grammar](word) is shared by the emitter, verifier, disassembler,
//! Cranelift lifter, and VM. Decoding a word stream does not verify a function
//! or grant execution authority.

pub mod word;

pub mod artifact;
mod catalog;
pub mod evidence;
pub mod native;
pub mod program;
pub mod verify;
pub mod wire;
