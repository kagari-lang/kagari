//! Authored standard providers and their separately installed Rust adapters.
mod collections;
mod debug;
mod json;
mod math;
mod random;

pub mod identity;
pub mod io;
pub mod namespaces;
pub mod portable;
pub mod source;

#[cfg(test)]
mod authored_standard;
#[cfg(test)]
mod tests;
