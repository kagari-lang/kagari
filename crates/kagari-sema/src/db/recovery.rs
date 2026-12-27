//! Recovery for unrepresentable source module identities.
use super::{
    DEFAULT_MAX_SEMANTIC_DIAGNOSTICS, SemanticDb,
    declarations::declare_analysis,
    full::{AnalysisPolicy, analyze_parsed},
    signatures::body_environment::BodyEnvironment,
    source_preparation::ParsedModule,
    views::{DiagnosticView, ProjectData},
};
use crate::{
    AnalysisResult, AnalyzedModule, aggregates::CatalogBuilder, analysis::error::AnalysisError,
    language::attributes, resolver::resolve::BodyResolver, typeck::check::prepare_body_signatures,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::lower::{lower_module_controlled, supplied_module_syntax};
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_syntax::parser::{ParseOptions, parse};
use std::{collections::BTreeMap, sync::Arc};

impl SemanticDb {
    /// Collects physical diagnostics even when an inline module identity is unrepresentable.
    /// Invalid children have no semantic view. Other preparation failures remain errors.
    pub fn recover_diagnostics(
        &mut self,
        sources: SourceSnapshot,
        cancel: &CancellationToken,
    ) -> Result<DiagnosticView, AnalysisError> {
        let mut diagnostics = BTreeMap::new();
        let (graph, modules) =
            self.prepare_declarations(&sources, Some(&mut diagnostics), None, cancel)?;
        let data = ProjectData::new(
            self.inputs(),
            sources,
            graph,
            modules,
            Default::default(),
            None,
        );
        Ok(DiagnosticView(data.collect_diagnostics(
            data.modules.values(),
            diagnostics,
            cancel,
        )?))
    }
}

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
        false,
        &cancel,
    ));
    let attributes = attributes::classify(&lowered.module, &cancel)?;
    let declared = declare_analysis(
        lowered,
        attributes,
        Default::default(),
        Default::default(),
        None,
        &cancel,
    )?;
    let prepared = declared.check_signatures(Default::default(), None, None, &cancel)?;
    let mut builder = CatalogBuilder::default();
    builder
        .add_module(
            &prepared.lowered,
            &prepared.declarations,
            &prepared.signatures,
            true,
            &cancel,
        )
        .expect("uncancelled recovery signatures");
    let aggregates = builder.finish_standalone(&cancel)?;
    let catalog = aggregates.scope(&cancel)?;
    let body_signatures = prepare_body_signatures(
        prepared.signatures.facts(),
        &prepared.declarations,
        &catalog,
        &cancel,
    )?;
    let resolver =
        BodyResolver::constants(&prepared.lowered.module, &prepared.names.facts, &cancel)?;
    Ok(analyze_parsed(
        &prepared,
        &ParsedModule::with_all_diagnostics(parsed, syntax.location()),
        AnalysisPolicy {
            evidence: None,
            prior: None,
            const_limits: Default::default(),
            max_semantic_diagnostics: DEFAULT_MAX_SEMANTIC_DIAGNOSTICS,
        },
        BodyEnvironment {
            resolver,
            signatures: body_signatures,
            imported_functions: Default::default(),
            imported_statics: Default::default(),
            imported_constants: Default::default(),
            constants: None,
            aggregates,
            body_reuse: None,
            reads: None,
        },
        &cancel,
    )?)
}
