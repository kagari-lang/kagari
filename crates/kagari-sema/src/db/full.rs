//! Whole-module checking and diagnostic presentation.
use super::{
    declarations::ModuleEvidence,
    signatures::{SignedModule, body_environment::BodyEnvironment},
    source_preparation::ParsedModule,
};
use crate::{
    AnalysisResult, AnalyzedModule,
    program::update::PriorBodies,
    semantic::selection::BodySelection,
    typeck::{BodyInputs, check::check_bodies_controlled, const_budget::ConstLimits},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_hir::collections::HashSet;
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use std::sync::Arc;

fn analyze_prepared(
    prepared: &SignedModule,
    policy: &AnalysisPolicy<'_>,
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
        reads,
    } = environment;
    let lowered = &prepared.lowered;
    if let Some(old) = policy.prior.and_then(|prior| prior.unchanged(prepared))
        && let Some(names) = old.names.rebind(prepared.names.facts())
    {
        observe::count("sema.module_rebinds", 1);
        return Ok(AnalysisResult {
            diagnostics: prepared.names.diagnostics.clone(),
            facts: AnalyzedModule {
                source_diagnostics: Arc::default(),
                aggregates,
                lowered: lowered.clone(),
                names,
                declarations: prepared.declarations.retained_bindings(&old.declarations),
                signatures: prepared.signatures.clone(),
                imported_functions,
                imported_statics,
                imported_constants,
                typed: old.typed.clone(),
            },
        });
    }
    let _stage = observe::span("sema.resolve");
    let names = resolver.finish(BodySelection::All)?;
    let declarations = prepared.declarations.with_bindings(lowered, &names, cancel);
    drop(_stage);
    let signatures = prepared.signatures.clone();
    let catalog = aggregates.scope(cancel)?;
    if policy.prior.is_none() {
        catalog.reads.replace(reads);
    }
    let _stage = observe::span("sema.bodies");
    let typed = check_bodies_controlled(
        lowered,
        &names,
        &declarations,
        BodyInputs {
            const_limits: policy.const_limits,
            prior: policy.prior,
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
    if let Some(evidence) = policy.evidence
        && let Some(reads) = catalog.reads.take()
    {
        cancel.check()?;
        let _ = evidence.candidates.set(reads);
    }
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
pub(super) struct AnalysisPolicy<'a> {
    pub(super) evidence: Option<&'a ModuleEvidence>,
    pub(super) prior: Option<PriorBodies<'a>>,
    pub(super) const_limits: ConstLimits,
    pub(super) max_semantic_diagnostics: usize,
}

/// Resolves selected lexical bodies, checks their facts and merges staged diagnostics.
pub(super) fn analyze_parsed(
    prepared: &SignedModule,
    parsed: &ParsedModule,
    policy: AnalysisPolicy<'_>,
    environment: BodyEnvironment<'_>,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<AnalyzedModule>, Cancelled> {
    let mut analyzed = analyze_prepared(prepared, &policy, environment, cancel)?;

    analyzed.facts.source_diagnostics = parsed.physical().shared_diagnostics();

    // A missing expression can have both a parser diagnostic on the next
    // token and a checker diagnostic at the insertion point. Keep the parser's
    // range in the merged view. The body retains its own error for validity.
    let gaps = parsed
        .diagnostics()
        .filter(|error| error.kind == DiagnosticKind::ExpectedExpression)
        .filter_map(|error| error.span.map(|span| span.start))
        .collect::<HashSet<_>>();
    if !gaps.is_empty() {
        analyzed.diagnostics.retain(|error| {
            error.kind != DiagnosticKind::ExpectedExpression
                || !error
                    .span
                    .is_some_and(|span| span.start == span.end && gaps.contains(&span.start))
        });
    }
    if analyzed.diagnostics.len() > policy.max_semantic_diagnostics {
        analyzed
            .diagnostics
            .truncate(policy.max_semantic_diagnostics);
        analyzed.diagnostics.push(Diagnostic::truncation(
            "semantic diagnostics",
            policy.max_semantic_diagnostics,
        ));
    }
    analyzed.diagnostics.extend(parsed.diagnostics().cloned());
    cancel.check()?;
    Ok(analyzed)
}
