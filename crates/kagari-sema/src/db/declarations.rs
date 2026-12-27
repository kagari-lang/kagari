//! Source lowering, import solving and declaration identities.
use super::{
    SourceReuse,
    semantic_cache::Fingerprint,
    source_cache::CachedLowering,
    source_preparation::{self, ParsedModule, PreparedSource, SourcePreparer},
};
use crate::{
    AnalysisResult, AnalyzedModule, DiagnosticBuffer,
    aggregates::candidates::CandidateReads,
    analysis::error::AnalysisError,
    db::SemanticDb,
    declarations::{AuthoredDeclarations, Declarations},
    language::{
        attributes::Attributes,
        items as language_items,
        types::{validate_constructors, validate_range_headers},
    },
};
use kagari_base::{cancellation::CancellationToken, identity::MAX_IDENTITY_PATH_SEGMENTS, observe};
use kagari_hir::{
    collections::HashMap,
    imports::{
        ModuleGraph, ModuleImportFacts, catalog::NamespaceCatalog, collect::collect_declarations,
        scope::DeclarationNames,
    },
    lower::LoweredModule,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileId,
    source::SourceFile,
    source_database::SourceSnapshot,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

#[cfg(test)]
mod tests;

/// The exact lowering and pre-signature declarations used by later stages.
#[derive(Debug)]
pub(crate) struct DeclaredModule {
    pub(super) attributes: Option<Arc<Attributes>>,
    pub(crate) lowered: Arc<LoweredModule>,
    pub(crate) names: Arc<AnalysisResult<DeclarationNames>>,
    pub(crate) declarations: Declarations,
}

#[derive(Debug)]
pub(super) struct ModuleEntry {
    pub(super) parsed: ParsedModule,
    pub(super) header: DeclaredModule,
    pub(super) items_digest: Fingerprint,
    pub(super) has_header_errors: bool,
    pub(super) diagnostics: DiagnosticBuffer,
    pub(super) checked: OnceLock<AnalysisResult<AnalyzedModule>>,
    pub(super) evidence: Arc<ModuleEvidence>,
}

/// Source-independent evidence from a completed module check.
#[derive(Debug, Default)]
pub(super) struct ModuleEvidence {
    pub(super) no_diagnostics: OnceLock<()>,
    pub(super) candidates: OnceLock<CandidateReads>,
}

/// Exact logical entries and the synthetic children of each physical document.
#[derive(Debug, Default)]
pub(super) struct DeclaredModules {
    pub(super) has_errors: bool,
    pub(super) entries: BTreeMap<FileId, ModuleEntry>,
    pub(super) inline_modules: HashMap<FileId, Vec<FileId>>,
}

impl ModuleEntry {
    pub(super) fn source(&self) -> &SourceFile {
        &self.header.lowered.source
    }
}

impl SemanticDb {
    pub(super) fn prepare_declarations(
        &mut self,
        source: &SourceSnapshot,
        invalid_children: Option<&mut BTreeMap<FileId, Vec<Diagnostic>>>,
        prior: Option<&SourceReuse>,
        cancel: &CancellationToken,
    ) -> Result<(ModuleGraph, DeclaredModules), AnalysisError> {
        cancel.check()?;
        let lowered_files = source_preparation::prepare(
            SourcePreparer {
                inline_ids: &mut self.inline_ids,
                limits: self.parse_limits,
                invalid_children,
                prior,
            },
            &mut self.source_cache,
            source,
            cancel,
        )?;
        cancel.check()?;

        #[cfg(test)]
        let limits = self.import_solver_limits;
        #[cfg(not(test))]
        let limits = None;
        let modules = lowered_files.values().map(|file| {
            let lowering = &file.lowering;
            (
                lowering.lowered.as_ref(),
                lowering.attributes.as_ref().map(|attrs| &attrs.derives),
            )
        });
        let _stage = observe::span("hir.imports");
        let graph = ModuleGraph::build_with_limits(
            modules,
            source.packages(),
            cancel,
            limits,
            None,
            prior.and_then(|prior| prior.catalog.upgrade()).as_deref(),
        )?;
        drop(_stage);
        finish_declarations(lowered_files, graph, cancel)
    }
}

pub(super) fn finish_declarations(
    lowered_files: BTreeMap<FileId, PreparedSource>,
    graph: ModuleGraph,
    cancel: &CancellationToken,
) -> Result<(ModuleGraph, DeclaredModules), AnalysisError> {
    let _stage = observe::span("sema.declarations");
    observe::count("sema.modules", lowered_files.len());
    let mut files = DeclaredModules::default();
    for (id, prepared) in lowered_files {
        cancel.check()?;
        let PreparedSource {
            parsed,
            lowering,
            authored,
        } = prepared;
        let CachedLowering {
            attributes,
            lowered,
            items_digest,
        } = lowering;
        let unit = graph
            .catalog
            .unit_for_lowering(&lowered)
            .expect("indexed source module");
        let imports = graph
            .imports_for(&unit)
            .expect("declared module is in graph")
            .clone();
        let declared = declare_analysis(
            lowered,
            attributes,
            imports,
            graph.catalog.clone(),
            authored,
            cancel,
        )?;
        validate_range_headers(&declared.lowered, &declared.declarations, cancel)?;
        let has_header_errors = parsed.has_header_errors(&declared.names.diagnostics, cancel)?;
        let mut diagnostics = declared.names.diagnostics.clone();
        diagnostics.extend(parsed.diagnostics().cloned());
        let file = ModuleEntry {
            parsed,
            header: declared,
            items_digest,
            has_header_errors,
            diagnostics,
            checked: OnceLock::new(),
            evidence: Default::default(),
        };
        let origin = file.source().origin_id();
        if origin != id {
            files.inline_modules.entry(origin).or_default().push(id);
        }
        files.has_errors |= !file.diagnostics.is_empty();
        files.entries.insert(id, file);
    }
    cancel.check()?;
    Ok((graph, files))
}

pub(crate) fn declare_analysis(
    lowered: Arc<LoweredModule>,
    attributes: Option<Arc<Attributes>>,
    imports: Arc<ModuleImportFacts>,
    catalog: Arc<NamespaceCatalog>,
    authored: Option<Arc<AuthoredDeclarations>>,
    cancel: &CancellationToken,
) -> Result<DeclaredModule, AnalysisError> {
    let (imports, catalog) = if imports.scope.source_unit().is_none()
        && lowered.source.module_identity().within_path_limit()
    {
        let graph = ModuleGraph::build_with_limits(
            [(
                lowered.as_ref(),
                attributes.as_ref().map(|attrs| &attrs.derives),
            )],
            &Default::default(),
            cancel,
            None,
            None,
            None,
        )?;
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
    let (facts, diagnostics) = collect_declarations(&lowered, imports, catalog, cancel);
    let mut names = AnalysisResult { facts, diagnostics };
    if let Some(facts) = &attributes {
        names.diagnostics.extend(facts.diagnostics.iter().cloned());
    }
    if !lowered.source.module_identity().within_path_limit() {
        names
            .diagnostics
            .push(Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                resource: "module identity path segments",
                limit: MAX_IDENTITY_PATH_SEGMENTS,
            }));
    }
    let mut declarations = Declarations::new(&names.facts, &lowered, authored, cancel)?;
    if lowered.source.module_identity().within_path_limit() {
        validate_constructors(
            &lowered.module,
            &declarations,
            &mut names.diagnostics,
            cancel,
        )?;
        let items = language_items::collect(&lowered, &declarations, &mut names.diagnostics);
        declarations.set_language_items(items);
    }
    Ok(DeclaredModule {
        attributes,
        lowered,
        names: Arc::new(names),
        declarations,
    })
}
