//! Recoverable source analysis and the checked HIR boundary for Kagari.
//!
//! # Reading the data
//!
//! [`lower::LoweredModule`] owns structural HIR plus source ranges. [`hir::item::Module`]
//! contains declarations and shared [`hir::nodes::HirNodes`] node tables. Child nodes are
//! connected by typed IDs; [`resolver::resolved::ResolvedNames`] and
//! [`typeck::table::TypeTable`] add independent name/type/call facts using those IDs.
//! The [`hir::ids`] documentation explains where each handle is looked up.
//!
//! ```text
//! source snapshot + installed declarations
//!   -> analysis preparation: parse/lower, namespaces, declarations, signatures
//!   -> body resolution + type checking -> facts and diagnostics
//!   -> CheckedProgram -> CheckedCompilation -> compiler elaboration and instance planning
//! ```
//!
//! This is a dependency outline, not a claim that every query scans or checks every
//! body. [`analysis::AnalysisDatabase`] prepares immutable snapshots; their query
//! APIs distinguish declaration, signature and body work.
//! HIR does not execute scripts. [`CheckedAnalysis`] validates a single module;
//! [`program::CheckedProgram`] fixes a complete dependency closure.
//! [`compile_input::program::CheckedCompilation`] admits that closure for compiler
//! elaboration; MIR verification and runtime execution have other owners.
//!
//! Start with [`lower::lower_module`] for a runnable node/storage example and
//! [`analyze_source`] for semantic analysis of a single, self-contained source.
//! The [repository reading guide](https://github.com/kagari-lang/kagari/blob/HEAD/docs/architecture/hir.md)
//! links the local and cross-module example traces to their implementation owners.

use crate::analysis::error::AnalysisError;
use crate::analysis::source_preparation::ParsedModule;
use crate::{
    analysis::{
        declarations::validate_attribute_names,
        records::{DeclarationRecord, SignatureRecord},
        recovery::recover_invalid_identity,
        signatures::BodyEnvironment,
    },
    declarations::{DeclarationBudget, Declarations},
    hir::ids::BodySelection,
    imports::{
        ModuleGraph, ModuleImportFacts, catalog::NamespaceCatalog, constants::ImportedConstants,
        functions::ImportedFunctions, statics::ImportedStatics, types::ImportedTypes,
    },
    language::{items as language_items, types::validate_constructors},
    resolver::{
        collect::{collect_declarations, resolve_bodies},
        resolved::ResolvedNames,
    },
    semantic::body::ModuleFacts,
    typeck::{
        applications::validate_signatures,
        check::{check_bodies_controlled, check_signatures},
        const_budget::ConstLimits,
        definition_registration,
        supertraits::validate,
    },
};
use analysis::AnalysisDatabase;
use kagari_common::{
    cancellation::{CancellationToken, Cancelled},
    identity::{MAX_IDENTITY_PATH_SEGMENTS, references::DefinitionReferenceError},
    span::Span,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind, Severity},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use smallvec::SmallVec;
use std::{ops::Deref, sync::Arc};
use typeck::associated_consts;

pub mod aggregates;
pub mod analysis;
pub mod builtin;
pub mod callable;
pub mod collections;
pub mod compile_input;
pub mod declarations;
pub mod hir;
pub mod imports;
pub mod language;
pub mod lower;
pub mod program;
pub mod resolver;
pub mod semantic;
pub mod source_inspection;
pub mod typeck;
pub mod types;
pub mod update_source;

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
    pub lowered: Arc<lower::LoweredModule>,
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
/// the dependency closure; [`compile_input::program::CheckedCompilation`] then admits
/// its declarations, sources and body facts together. External callers cannot mutate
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
    pub fn to_unverified(&self) -> AnalyzedModule {
        self.0.clone()
    }

    pub(crate) fn from_analyzed(module: &AnalyzedModule) -> Self {
        Self(module.clone())
    }
}

/// Internal signature-stage bundle passed to body checking.
///
/// Pairs the exact lowering with shared owned signature records. The record's local
/// diagnostics are retained when the signature stage adds checks against completed aggregates.
#[derive(Debug, Clone)]
pub(crate) struct PreparedSignatures {
    lowered: Arc<lower::LoweredModule>,
    record: Arc<SignatureRecord>,
}

impl PreparedSignatures {
    /// Validates signature contracts that require all modules' aggregate declarations to exist.
    fn completed_signatures(
        &self,

        aggregates: &aggregates::AggregateCatalog,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<AnalysisResult<typeck::ModuleSignatures>>>, Cancelled> {
        cancel.check()?;
        if !self.lowered.source.module_identity().within_path_limit() {
            return Ok(None);
        }
        let mut diagnostics = DiagnosticBuffer::new();
        language_items::validate_shapes(
            &self.lowered,
            &self.record.declarations,
            aggregates,
            &mut diagnostics,
            cancel,
        );

        associated_consts::validate(
            &self.lowered,
            &self.record.declarations,
            aggregates,
            self.record.signatures.facts().type_table(),
            &mut diagnostics,
            cancel,
        );
        validate(
            &self.lowered,
            &self.record.declarations,
            aggregates,
            &mut diagnostics,
            cancel,
        );
        validate_signatures(
            &self.lowered,
            &self.record.declarations,
            self.record.signatures.facts(),
            aggregates,
            &mut diagnostics,
            cancel,
        );
        for (first, second) in aggregates.overlapping_implementations() {
            cancel.check()?;
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                    trait_name: first
                        .trait_type
                        .declaration
                        .name()
                        .map(str::to_owned)
                        .unwrap_or_default(),
                    type_name: first.for_type.display_name(),
                    reason: format!(
                        "overlapping implementations in {} and {}",
                        first.id.module(),
                        second.id.module()
                    ),
                })
                .with_span(Span::default()),
            );
        }
        cancel.check()?;
        if diagnostics.is_empty() {
            return Ok(None);
        }
        let mut result = self.record.signatures.as_ref().clone();
        result.diagnostics.extend(diagnostics);
        Ok(Some(Arc::new(result)))
    }
}

/// Internal declaration-stage bundle: shared lowering, resolved module names and declaration sites.
#[derive(Debug, Clone)]
pub(crate) struct DeclaredAnalysis {
    lowered: Arc<lower::LoweredModule>,
    record: Arc<DeclarationRecord>,
}

impl DeclaredAnalysis {
    /// Checks signatures against this request's declarations and imported types.
    fn check_signatures(
        self,
        imported_types: ImportedTypes,
        budget: &mut DeclarationBudget,
        cancel: &CancellationToken,
    ) -> Result<PreparedSignatures, DefinitionReferenceError> {
        let mut declarations = self.record.declarations.clone();
        declarations.imported_types = imported_types;
        let signatures = Arc::new(
            check_signatures(&self.lowered, &declarations, cancel)
                .map_err(|_| DefinitionReferenceError::Cancelled)?,
        );
        definition_registration::implementation_members(
            &self.lowered,
            &mut declarations,
            signatures.facts(),
            budget,
            cancel,
        )?;
        Ok(PreparedSignatures {
            lowered: self.lowered,
            record: Arc::new(SignatureRecord {
                names: self.record.names.clone(),
                declarations,
                signatures,
            }),
        })
    }
}

fn declare_analysis(
    lowered: Arc<lower::LoweredModule>,
    imports: Arc<ModuleImportFacts>,
    catalog: Arc<NamespaceCatalog>,
    cancel: &CancellationToken,
) -> Result<DeclaredAnalysis, AnalysisError> {
    let (imports, catalog) =
        if imports.scope.unit.is_none() && lowered.source.module_identity().within_path_limit() {
            let graph = ModuleGraph::build([lowered.as_ref()], cancel)?;
            let unit = graph
                .catalog
                .unit_for_lowering(&lowered)
                .expect("indexed source module");
            (
                graph.imports_for(&unit).expect("module node").clone(),
                graph.catalog,
            )
        } else {
            (imports, catalog)
        };
    let mut names = collect_declarations(&lowered, imports, catalog, cancel);
    validate_attribute_names(&lowered, &mut names.diagnostics, cancel)?;
    if !lowered.source.module_identity().within_path_limit() {
        names
            .diagnostics
            .push(Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                resource: "module identity path segments",
                limit: MAX_IDENTITY_PATH_SEGMENTS,
            }));
    }
    let mut declarations = Declarations::new(&names.facts, &lowered);
    if lowered.source.module_identity().within_path_limit() {
        validate_constructors(
            &lowered.module,
            &declarations,
            &mut names.diagnostics,
            cancel,
        )?;
        declarations.language_items =
            language_items::collect(&lowered, &declarations, &mut names.diagnostics);
    }
    Ok(DeclaredAnalysis {
        lowered,
        record: Arc::new(DeclarationRecord {
            names: Arc::new(names),
            declarations,
        }),
    })
}

fn analyze_prepared(
    prepared: PreparedSignatures,
    const_limits: ConstLimits,
    environment: BodyEnvironment,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<AnalyzedModule>, Cancelled> {
    let BodyEnvironment {
        signatures: body_signatures,
        imported_functions,
        imported_statics,
        imported_constants,
        constants,
        aggregates,
    } = environment;
    let PreparedSignatures { lowered, record } = prepared;
    let names = AnalysisResult {
        facts: resolve_bodies(&lowered, &record.names.facts, BodySelection::All, cancel),
        diagnostics: record.names.diagnostics.clone(),
    };
    let declarations = record
        .declarations
        .clone()
        .with_bindings(&lowered, &names.facts, cancel);
    let signatures = record.signatures.clone();
    let typed = check_bodies_controlled(
        &lowered,
        &names.facts,
        &declarations,
        typeck::BodyInputs {
            const_limits,
            selection: BodySelection::All,
            signatures: &signatures,
            body_signatures: &body_signatures,
            imported_functions: &imported_functions,
            imported_statics: &imported_statics,
            imported_constants: &imported_constants,
            constants: constants.as_deref(),
            aggregates: &aggregates,
        },
        cancel,
    )?;
    let mut diagnostics = names.diagnostics.clone();
    diagnostics.extend(typed.diagnostics);
    cancel.check()?;
    Ok(AnalysisResult {
        facts: AnalyzedModule {
            source_diagnostics: Arc::default(),
            aggregates,
            lowered,
            names: names.facts,
            declarations,
            signatures,
            imported_functions,
            imported_statics,
            imported_constants,
            typed: typed.facts,
        },
        diagnostics,
    })
}

/// Analyzes one source without adding library inputs.
///
/// Returns recoverable facts and source diagnostics. This convenience entrypoint
/// creates a fresh database; use [`AnalysisDatabase`] for additional inputs or staged queries.
///
/// # Errors
///
/// Returns [`AnalysisError`] if analysis cannot prepare the source or its declaration identities.
///
/// # Example
///
/// ```
/// use kagari_hir::{analyze_source, hir::expr::ExprKind, types::TypeId};
/// use kagari_source::source::SourceFile;
/// use kagari_types::scalar::BuiltinType;
///
/// let source = SourceFile::new("add.kgr", "fn add(x: i32) -> i32 { val y = x + 1; y }");
/// let analysis = analyze_source(&source).unwrap();
/// let facts = analysis.facts();
/// let (sum, _) = facts.lowered.module.nodes.expressions()
///     .find(|(_, expr)| matches!(expr.kind, ExprKind::Binary { .. })).unwrap();
/// assert_eq!(facts.typed.type_table().expr_type(sum), Some(TypeId::Builtin(BuiltinType::I32)));
/// assert!(analysis.into_codegen().is_ok());
/// ```
pub fn analyze_source(
    source: &SourceFile,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    if !source.module_identity().within_path_limit() {
        return recover_invalid_identity(source);
    }
    let cancel = CancellationToken::default();
    let snapshot = AnalysisDatabase::default().snapshot(
        SourceSnapshot::single_file(Arc::new(source.clone())),
        &cancel,
    )?;
    Ok(snapshot
        .file(source.id())
        .expect("requested source belongs to its snapshot")
        .to_unverified())
}

/// Per-analysis constant-evaluation and semantic diagnostic limits.
pub(crate) struct AnalysisPolicy {
    const_limits: ConstLimits,
    max_semantic_diagnostics: usize,
}

/// Resolves selected lexical bodies, checks their facts and merges staged diagnostics.
pub(crate) fn analyze_parsed(
    prepared: PreparedSignatures,
    parsed: &ParsedModule,
    policy: AnalysisPolicy,
    environment: BodyEnvironment,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<AnalyzedModule>, Cancelled> {
    let mut analyzed = analyze_prepared(prepared, policy.const_limits, environment, cancel)?;

    analyzed.facts.source_diagnostics = parsed.physical().shared_diagnostics();

    if analyzed.diagnostics.len() > policy.max_semantic_diagnostics {
        analyzed
            .diagnostics
            .truncate(policy.max_semantic_diagnostics);
        analyzed
            .diagnostics
            .push(Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                resource: "semantic diagnostics",
                limit: policy.max_semantic_diagnostics,
            }));
    }
    analyzed.diagnostics.extend(parsed.diagnostics().cloned());
    cancel.check()?;
    Ok(analyzed)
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
