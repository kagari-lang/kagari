//! Compiler orchestration and lowering from checked semantics to executable contracts.
pub mod bytecode;
#[cfg(feature = "source")]
pub mod source;
#[cfg(all(test, feature = "source"))]
mod tests;
