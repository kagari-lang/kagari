//! Whole-module checking and diagnostic presentation.
use super::{
    signatures::{SignedModule, body_environment::BodyEnvironment},
    source_preparation::ParsedModule,
};
use crate::{
    AnalysisResult, AnalyzedModule,
    semantic::selection::BodySelection,
    typeck::{BodyInputs, check::check_bodies_controlled, const_budget::ConstLimits},
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use std::sync::Arc;

fn analyze_prepared(
    prepared: &SignedModule,
    const_limits: ConstLimits,
    environment: BodyEnvironment<'_>,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<AnalyzedModule>, Cancelled> {
    let BodyEnvironment {
        resolver,
        signatures: body_signatures,
        imported_functions,
        imported_statics,
        imported_constants,
        constants,
        aggregates,
        body_reuse,
    } = environment;
    let lowered = &prepared.lowered;
    let names = resolver.finish(BodySelection::All)?;
    let declarations = prepared.declarations.with_bindings(lowered, &names, cancel);
    let signatures = prepared.signatures.clone();
    let catalog = aggregates.scope(cancel)?;
    let typed = check_bodies_controlled(
        lowered,
        &names,
        &declarations,
        BodyInputs {
            const_limits,
            selection: BodySelection::All,
            signatures: &signatures,
            body_signatures: &body_signatures,
            imported_functions: &imported_functions,
            imported_statics: &imported_statics,
            imported_constants: &imported_constants,
            constants: constants.as_deref(),
            aggregates: &catalog,
            body_reuse,
        },
        cancel,
    )?;
    let mut diagnostics = prepared.names.diagnostics.clone();
    diagnostics.extend(typed.diagnostics);
    cancel.check()?;
    Ok(AnalysisResult {
        facts: AnalyzedModule {
            source_diagnostics: Arc::default(),
            aggregates,
            lowered: lowered.clone(),
            names,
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

/// Per-analysis constant-evaluation and semantic diagnostic limits.
pub(super) struct AnalysisPolicy {
    pub(super) const_limits: ConstLimits,
    pub(super) max_semantic_diagnostics: usize,
}

/// Resolves selected lexical bodies, checks their facts and merges staged diagnostics.
pub(super) fn analyze_parsed(
    prepared: &SignedModule,
    parsed: &ParsedModule,
    policy: AnalysisPolicy,
    environment: BodyEnvironment<'_>,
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
