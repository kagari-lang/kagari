//! Signature-only queries. A checked view shares Sema's immutable facts
//! and their original diagnostics. No call here asks for a checked body.

use crate::{Declarations, Module, syntax::WrittenType};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::{
    analysis::error::AnalysisError, db::ProjectView, typeck::table::ResolvedTypeRef,
};
use kagari_source::{diagnostic::Diagnostic, identity::FileSpan, source::SourceFile};
use kagari_types::ty::substitution::TypeTransformError;
use thiserror::Error;

pub mod implementations;
pub mod members;
pub mod names;

/// Signature diagnostics grouped by their logical source in this snapshot.
#[derive(Debug, Clone, Copy)]
pub struct SignatureDiagnostics<'a> {
    pub source: &'a SourceFile,
    pub diagnostics: &'a [Diagnostic],
}

/// Failure to open or use a checked view. Invalid inputs leave the original
/// declaration view available. Cancelled operations can be retried.
#[derive(Debug, Error)]
pub enum QueryError<'a> {
    #[error(transparent)]
    Analysis(#[from] AnalysisError),

    #[error("shared signatures contain errors in {} module(s)", .0.len())]
    Invalid(Vec<SignatureDiagnostics<'a>>),

    #[error("the declaration belongs to another frontend snapshot")]
    ForeignSnapshot,

    #[error("no checked signature fact for {0:?}")]
    Unavailable(FileSpan),

    #[error("cannot substitute field types at {site:?}: {reason:?}")]
    Substitution {
        site: FileSpan,
        reason: TypeTransformError,
    },
}

/// A checked view of this snapshot's shared signature environment.
/// Dependencies participate in resolution. Inventory walks remain scoped
/// to the packages explicitly selected by the caller.
#[derive(Clone, Copy, Debug)]
pub struct Signatures<'a> {
    pub(crate) project: &'a ProjectView,
}

impl<'a> Declarations<'a> {
    /// Ask Sema to prepare the shared signature environment on demand.
    /// A returned signature table alone can contain recovered facts. Require
    /// the validity decision shared by every module before exposing a view.
    pub fn signatures(&self, cancel: &CancellationToken) -> Result<Signatures<'a>, QueryError<'a>> {
        let project = self.project;
        if !self.modules[0].view.declarations_eligible(cancel)? {
            let mut failures = Vec::new();
            for view in project.modules() {
                let diagnostics = view.signature_diagnostics(cancel)?;
                if !diagnostics.is_empty() {
                    failures.push(SignatureDiagnostics {
                        source: view.source(),
                        diagnostics,
                    });
                }
            }
            return Err(QueryError::Invalid(failures));
        }
        Ok(Signatures { project })
    }
}

impl<'a> Signatures<'a> {
    pub(crate) fn check(self, module: Module<'a>) -> Result<(), QueryError<'a>> {
        if !self.project.owns_module(module.view) {
            return Err(QueryError::ForeignSnapshot);
        }
        Ok(())
    }

    /// The type and target recorded for this exact reference. Structural
    /// types can have no declaration target. A missing fact is an explicit
    /// error, never a request to type-check an enclosing body.
    pub fn resolve(
        self,
        written: WrittenType<'a>,
        cancel: &CancellationToken,
    ) -> Result<&'a ResolvedTypeRef, QueryError<'a>> {
        self.check(written.module)?;
        written
            .module
            .view
            .signatures(cancel)?
            .signature_facts()
            .type_ref(written.id)
            // Some annotations, including constants, defer their diagnostics
            // until body checking. Never present a recovery type as resolved.
            .filter(|fact| !fact.ty.is_unresolved())
            .ok_or_else(|| QueryError::Unavailable(written.span()))
    }
}
