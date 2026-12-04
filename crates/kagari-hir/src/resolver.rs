//! Module/lexical name resolution; qualified members use the shared import namespace catalog.

pub mod collect;
pub(crate) mod resolve;
pub mod resolved;
pub mod table;
