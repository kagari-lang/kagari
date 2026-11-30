//! Authored standard providers and their separately installed Rust adapters.
mod foundation;

pub mod identity;
pub mod io;
pub mod namespaces;
pub mod portable;
pub mod source;

#[cfg(test)]
mod authored_standard;
#[cfg(test)]
mod test_library;
#[cfg(test)]
mod tests;
