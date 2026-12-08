//! Compile immutable products outside Runtime; bind native authority at installation.
mod compact;

pub use compact::{CompactJitError, link_entry};

#[cfg(test)]
pub(crate) mod legacy;
