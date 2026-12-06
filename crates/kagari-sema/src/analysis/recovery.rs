//! Recovery for unrepresentable source module identities.
use crate::{
    AnalysisPolicy, AnalysisResult, AnalyzedModule,
    aggregates::AggregateCatalog,
    analysis::{
        error::AnalysisError, signatures::BodyEnvironment, source_preparation::ParsedModule,
    },
    analyze_parsed, declare_analysis,
    resolver::resolve::BodyResolver,
    typeck::check::prepare_body_signatures,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::lower::{lower_module_controlled, supplied_module_syntax};
use kagari_source::source::SourceFile;
use kagari_syntax::parser::{ParseOptions, parse};
use std::sync::Arc;

/// Produces recoverable analysis with diagnostics for an over-limit source module identity.
pub(crate) fn recover_invalid_identity(
    source: &SourceFile,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    let cancel = CancellationToken::default();
    let parsed =
        parse(source, ParseOptions::default(), &cancel).expect("uncancelled recovery parse");
    let syntax =
        supplied_module_syntax(&parsed).ok_or(AnalysisError::InvalidSourceRange(source.id()))?;
    let lowered = Arc::new(lower_module_controlled(
        Arc::new(source.clone()),
        &syntax,
        &cancel,
    ));
    let declared = declare_analysis(lowered, Default::default(), Default::default(), &cancel)?;
    let prepared =
        declared.check_signatures(Default::default(), &mut Default::default(), &cancel)?;
    let mut aggregates = AggregateCatalog::default();
    aggregates
        .add_module(
            &prepared.lowered,
            &prepared.record.declarations,
            prepared.record.signatures.facts(),
            &cancel,
        )
        .expect("uncancelled recovery signatures");
    let body_signatures = prepare_body_signatures(
        prepared.record.signatures.facts(),
        &prepared.record.declarations,
        &aggregates,
        &cancel,
    )?;
    let resolver = BodyResolver::constants(
        &prepared.lowered.module,
        &prepared.record.names.facts,
        &cancel,
    )?;
    Ok(analyze_parsed(
        &prepared,
        &ParsedModule::with_all_diagnostics(parsed, syntax.location()),
        AnalysisPolicy {
            const_limits: Default::default(),
            max_semantic_diagnostics: super::DEFAULT_MAX_SEMANTIC_DIAGNOSTICS,
        },
        BodyEnvironment {
            resolver,
            signatures: body_signatures,
            imported_functions: Default::default(),
            imported_statics: Default::default(),
            imported_constants: Default::default(),
            constants: None,
            aggregates,
        },
        &cancel,
    )?)
}
