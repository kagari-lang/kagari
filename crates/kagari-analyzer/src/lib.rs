//! Protocol-neutral editor queries borrowing immutable semantic analysis results.
//!
//! Preparation, checked facts and compiler admission belong to `kagari-sema`.
//! These views select source positions and build editor projections only on demand;
//! the editor workspace owns source delivery, and the binary owns LSP synchronization.

pub mod calls;
pub mod declarations;
pub mod documentation;
pub mod file;
pub mod ide;
pub mod lexical_index;
pub mod methods;
pub mod navigation;
pub mod snapshot;
mod staged;
pub mod workspace;

use crate::snapshot::SnapshotQueries;
use kagari_sema::db::ProjectView;

/// Editor adapter for the project's declaration, signature and body queries.
pub trait AnalyzerQueries {
    /// Opens an editor view without preparing deeper semantic facts.
    fn queries(&self) -> SnapshotQueries<'_>;
}

impl AnalyzerQueries for ProjectView {
    fn queries(&self) -> SnapshotQueries<'_> {
        SnapshotQueries::new(self)
    }
}

mod namespaces;
mod scope;
mod sites;

#[cfg(test)]
mod query_tests;
