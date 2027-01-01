//! Recoverable semantic analysis and the checked source boundary for Kagari.
//!
//! # Reading the data
//!
//! [`LoweredModule`] owns structural HIR plus source ranges. [`kagari_hir::hir::item::Module`]
//! contains declarations and shared [`kagari_hir::hir::nodes::HirNodes`] node tables. Child nodes are
//! connected by typed IDs; [`resolver::resolved::ResolvedNames`] and
//! [`typeck::table::TypeTable`] add independent name/type/call facts using those IDs.
//! The [`kagari_hir::hir::ids`] documentation explains where each handle is looked up.
//!
//! ```text
//! source snapshot + installed declarations
//!   -> analysis preparation: parse/lower, namespaces, declarations, signatures
//!   -> body resolution + type checking -> facts and diagnostics
//!   -> CheckedProgram -> CheckedSourceModule views -> compiler elaboration and instance planning
//! ```
//!
//! This is a dependency outline, not a claim that every query scans or checks every
//! body. [`db::SemanticDb`] prepares immutable snapshots; their query
//! APIs distinguish declaration, signature and body work.
//! Semantic analysis does not execute scripts. [`CheckedAnalysis`] validates a single module;
//! [`program::CheckedProgram`] fixes a complete dependency closure.
//! [`compile_input::program::CheckedSourceModule::for_program`] validates the source
//! inputs for compiler elaboration; executable admission, MIR verification and
//! runtime execution have other owners.
//!
//! Start with [`kagari_hir::lower::lower_module`] for a runnable node/storage example and
//! [`analyze_source`] for semantic analysis of a single, self-contained source.
//! The [repository reading guide](https://github.com/kagari-lang/kagari/blob/HEAD/docs/architecture/hir.md)
//! links the local and cross-module example traces to their implementation owners.

// Proving Sync for parallel checks traverses the project's nested signature storage.
#![recursion_limit = "256"]

use crate::{
    analysis::error::AnalysisError,
    db::{SemanticDb, recovery::recover_invalid_identity},
    declarations::Declarations,
    resolver::resolved::ResolvedNames,
    semantic::body::ModuleFacts,
    typed_imports::{
        constants::ImportedConstants, functions::ImportedFunctions, statics::ImportedStatics,
    },
};
use kagari_hir::lower::LoweredModule;
use kagari_source::{
    diagnostic::{Diagnostic, Severity},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use smallvec::SmallVec;
use std::{ops::Deref, sync::Arc};

pub mod aggregates;
pub mod analysis;
pub mod builtin;
pub mod callable;
pub mod compile_input;
mod components;
pub mod db;
pub mod declarations;
pub mod language;
pub mod program;
pub mod resolver;
pub mod semantic;
mod spelling;
pub mod typeck;
pub mod typed_imports;
pub mod types;

/// Analysis diagnostics with four inline slots; additional diagnostics spill to the heap.
pub type DiagnosticBuffer = SmallVec<[Diagnostic; 4]>;

/// Owned diagnostic buffer used by checked-conversion failure paths.
pub type BoxedDiagnosticBuffer = Box<DiagnosticBuffer>;

/// A module's lowered syntax plus independently produced semantic facts.
///
/// ```text
/// AnalyzedModule
/// +-- lowered: Arc<LoweredModule> -> source + origin-bearing Module/HirNodes + input kind
/// +-- names: ResolvedNames       -> ExprId/PlaceId -> bindings, shared namespaces
/// +-- declarations              -> source declarations and canonical identities
/// +-- signatures: Arc<AnalysisResult<ModuleSignatures>>
/// +-- typed: ModuleFacts      -> per-body types and selected operations
/// +-- aggregates                -> nominal/trait/implementation catalog
/// `-- imported_functions        -> callable facts for cross-module targets
/// ```
///
/// Facts may accompany error diagnostics; only the checked conversion produces
/// [`CheckedAnalysis`] for executable lowering. Canonical declaration names can
/// be compared across analyses, but local nodes, source coordinates and bindings
/// still belong to this exact lowering and source revision.
#[derive(Debug, Clone)]
pub struct AnalyzedModule {
    /// Complete physical parse evidence, separate from projected display diagnostics.
    pub(crate) source_diagnostics: Arc<DiagnosticBuffer>,
    /// Nominal types, traits and implementation facts available to this analysis.
    pub aggregates: aggregates::AggregateCatalog,
    /// Shared matching source, node storage and source ranges.
    pub lowered: Arc<LoweredModule>,
    /// Resolved scope, expression, place and pattern bindings.
    pub names: ResolvedNames,
    /// Declaration and binding records for this analysis.
    pub declarations: Declarations,
    /// Checked or recovered function/constant facts, including expression types.
    pub typed: ModuleFacts,
    /// Shared signature-stage facts and their diagnostics.
    pub signatures: Arc<AnalysisResult<typeck::ModuleSignatures>>,
    /// Signatures/identities of callable declarations reached through imports.
    pub imported_functions: ImportedFunctions,
    /// Canonical runtime static contracts reached through imports.
    pub imported_statics: ImportedStatics,
    /// Checked source constants, retaining their original declaration identity.
    pub imported_constants: ImportedConstants,
}

/// Useful analysis facts together with diagnostics, including recoverable errors.
///
/// Retrieving [`Self::facts`] does not validate the result. [`Self::into_checked`]
/// rejects error-severity diagnostics, while warnings do not prevent extraction.
/// Only the specialized code-generation conversion creates the checked HIR boundary.
#[derive(Debug, Clone)]
pub struct AnalysisResult<T> {
    /// Produced facts; validity is determined together with the diagnostics.
    pub(crate) facts: T,
    /// Diagnostics retained alongside the facts.
    pub(crate) diagnostics: DiagnosticBuffer,
}

impl<T> AnalysisResult<T> {
    /// Borrows facts even when error diagnostics are present.
    pub fn facts(&self) -> &T {
        &self.facts
    }

    /// Borrows diagnostics in the producer's accumulated order.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Extracts facts when no error-severity diagnostic is present.
    ///
    /// # Errors
    ///
    /// Returns the complete diagnostic buffer if any entry has error severity.
    /// This generic operation alone does not create the code-generation seal.
    pub fn into_checked(self) -> Result<T, BoxedDiagnosticBuffer> {
        if self
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            Err(Box::new(self.diagnostics))
        } else {
            Ok(self.facts)
        }
    }
}

/// An immutable single-module analysis whose source and semantic checks succeeded.
///
/// This is analysis evidence, not a complete compiler input. Program checking fixes
/// the dependency closure; [`compile_input::program::CheckedSourceModule`] then
/// presents its source declarations and body facts together. External callers cannot mutate
/// this checked envelope or construct it from an arbitrary diagnostic-free payload.
#[derive(Debug, Clone)]
pub struct CheckedAnalysis(AnalyzedModule);

impl Deref for CheckedAnalysis {
    type Target = AnalyzedModule;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl CheckedAnalysis {
    /// Clones the semantic facts without retaining checked admission evidence.
    #[cfg(test)]
    pub(crate) fn to_unverified(&self) -> AnalyzedModule {
        self.0.clone()
    }

    pub(crate) fn from_analyzed(module: &AnalyzedModule) -> Self {
        Self(module.clone())
    }
}

/// Analyzes one source without adding library inputs.
///
/// Returns recoverable facts and source diagnostics. This convenience entrypoint
/// creates a fresh database; use [`db::SemanticDb`] for additional inputs or staged queries.
///
/// # Errors
///
/// Returns [`AnalysisError`] if analysis cannot prepare the source or its declaration identities.
///
/// # Example
///
/// ```
/// use kagari_hir::hir::expr::ExprKind;
/// use kagari_sema::analyze_source;
/// use kagari_types::ty::Ty;
/// use kagari_source::source::SourceFile;
/// use kagari_types::scalar::BuiltinType;
///
/// let source = SourceFile::new("add.kgr", "fn add(x: i32) -> i32 { val y = x + 1; y }");
/// let analysis = analyze_source(&source).unwrap();
/// let facts = analysis.facts();
/// let (sum, _) = facts.lowered.module.nodes.expressions()
///     .find(|(_, expr)| matches!(expr.kind, ExprKind::Binary { .. })).unwrap();
/// assert_eq!(facts.typed.type_table().expr_type(sum), Some(Ty::builtin(BuiltinType::I32)));
/// assert!(analysis.into_codegen().is_ok());
/// ```
pub fn analyze_source(
    source: &SourceFile,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    if !source.module_identity().within_path_limit() {
        return recover_invalid_identity(source);
    }
    let cancel = Default::default();
    let snapshot = SemanticDb::default().snapshot(
        SourceSnapshot::single_file(Arc::new(source.clone())),
        &cancel,
    )?;
    Ok(snapshot
        .module(source.id())
        .expect("requested source belongs to its snapshot")
        .analyze(&cancel)?
        .clone())
}

#[cfg(test)]
mod tests;

impl AnalysisResult<AnalyzedModule> {
    /// Validates diagnostics before adopting analyzed source for code generation.
    ///
    /// # Errors
    ///
    /// Returns source or analysis diagnostics when checking failed.
    pub fn into_codegen(self) -> Result<CheckedAnalysis, BoxedDiagnosticBuffer> {
        if self
            .facts
            .source_diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return Err(Box::new((*self.facts.source_diagnostics).clone()));
        }
        Ok(CheckedAnalysis(self.into_checked()?))
    }
}
