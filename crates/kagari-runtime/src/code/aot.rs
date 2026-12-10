//! Errors at the trusted AOT image mount boundary.

use thiserror::Error;

use super::LinkError;

/// A trusted AOT image could not be admitted onto its verified product.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum AotAdmissionError {
    #[error("AOT body table length mismatch: expected {expected}, got {actual}")]
    BodyTableSize { expected: usize, actual: usize },

    #[error("the verified artifact entry has no AOT body")]
    WrongEntry,

    #[error(transparent)]
    Link(#[from] LinkError),
}
