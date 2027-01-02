//! Protocol-neutral editor feature queries over syntax or an exact semantic view.

mod annotations;
pub mod code_actions;
pub mod code_lens;
pub mod completion;
mod constructors;
mod cursor;
mod enum_arms;
pub mod hierarchy;
pub mod highlight;
pub mod hover;
pub mod imports;
pub mod inlay_hints;
mod placeholder;
pub mod references;
pub mod semantic_tokens;
pub mod signature;
pub mod structure;
pub mod symbols;
pub mod syntax_edit;
mod trait_stubs;
mod type_definition;
mod type_origins;
pub(crate) mod visibility;
