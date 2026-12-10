//! Shared signature contracts and request-local constant prerequisites.
use super::{
    SignatureReuse,
    declarations::{DeclaredModule, ModuleEntry},
    semantic_cache::WorkspaceCache,
};
use crate::{
    AnalysisResult, DiagnosticBuffer,
    aggregates::{
        AggregateCatalog, CatalogBuilder, CatalogView,
        implementations::overlap::ImplementationOverlapIndex,
    },
    analysis::error::AnalysisError,
    declarations::Declarations,
    language::items as language_items,
    typeck::{
        ModuleSignatures,
        applications::validate_signatures,
        associated_consts,
        check::{callable_contracts::CallableContracts, check_signatures},
        definition_registration,
        diagnostics::anchor_items,
        supertraits::validate,
    },
    typed_imports::types::{ImportedTypes, PureTypeSurfaces, WorkspaceTypeSurfaces},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, references::DefinitionReferenceError},
    span::Span,
};
use kagari_hir::{
    collections::HashMap,
    imports::{ModuleGraph, declared::DeclarationBudget, scope::DeclarationNames},
    lower::LoweredModule,
};
use kagari_source::{diagnostic::Diagnostic, identity::FileId, source::SourceFile};
use std::{collections::BTreeMap, sync::Arc};

pub(super) mod body_environment;

#[cfg(test)]
mod tests;

/// Signatures and expanded declaration identities bound to the same lowering as the header.
#[derive(Debug)]
pub(crate) struct SignedModule {
    pub(crate) lowered: Arc<LoweredModule>,
    pub(crate) names: Arc<AnalysisResult<DeclarationNames>>,
    pub(crate) declarations: Declarations,
    pub(crate) signatures: Arc<AnalysisResult<ModuleSignatures>>,
    pub(super) diagnostics: DiagnosticBuffer,
}

impl SignedModule {
    pub(crate) fn source(&self) -> &SourceFile {
        &self.lowered.source
    }

    pub(crate) fn lowered(&self) -> &LoweredModule {
        &self.lowered
    }

    pub(crate) fn declarations(&self) -> &Declarations {
        &self.declarations
    }

    pub(crate) fn signatures(&self) -> &AnalysisResult<ModuleSignatures> {
        &self.signatures
    }

    pub(crate) fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
}

#[derive(Debug)]
pub(crate) struct SignatureFacts {
    pub(crate) files: BTreeMap<FileId, SignedModule>,
    pub(crate) aggregates: AggregateCatalog,
    pub(super) shared_valid: bool,
    pub(super) cache: Option<WorkspaceCache>,
    pub(super) reuse: SignatureReuse,
}

/// Canonical workspace signature inputs. Source sites and the current catalog are
/// built independently even when refinement and type resolution can be replayed.
#[derive(Debug)]
pub(super) struct PureSignatures {
    types: PureTypeSurfaces,
    functions: HashMap<ModuleIdentity, CallableContracts>,
}

impl SignedModule {
    /// Validates signature contracts that require all modules' aggregate declarations to exist.
    fn completed_signatures(
        &self,
        aggregates: &CatalogView<'_>,
        overlaps: &mut ImplementationOverlapIndex<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<AnalysisResult<ModuleSignatures>>>, Cancelled> {
        cancel.check()?;
        if !self.lowered.source.module_identity().within_path_limit() {
            return Ok(None);
        }
        let mut diagnostics = DiagnosticBuffer::new();
        language_items::validate_shapes(
            &self.lowered,
            &self.declarations,
            aggregates,
            &mut diagnostics,
            cancel,
        );

        associated_consts::validate(
            &self.lowered,
            &self.declarations,
            aggregates,
            self.signatures.facts().signature_facts(),
            &mut diagnostics,
            cancel,
        );
        validate(
            &self.lowered,
            &self.declarations,
            aggregates,
            &mut diagnostics,
            cancel,
        )?;
        validate_signatures(
            &self.lowered,
            &self.declarations,
            self.signatures.facts(),
            aggregates,
            &mut diagnostics,
            cancel,
        );
        let source_span = |span: Span| self.lowered.source.span(span);
        overlaps.diagnose(aggregates, source_span, &mut diagnostics, cancel)?;
        cancel.check()?;
        if diagnostics.is_empty() {
            return Ok(None);
        }
        let mut result = self.signatures.as_ref().clone();
        result
            .facts
            .diagnostics
            .extend(anchor_items(&self.lowered, &mut diagnostics, cancel)?);
        result.diagnostics.extend(diagnostics);
        Ok(Some(Arc::new(result)))
    }
}

impl DeclaredModule {
    /// Checks signatures against this request's declarations and imported types.
    pub(crate) fn check_signatures(
        &self,
        imported_types: ImportedTypes,
        budget: &mut DeclarationBudget,
        contracts: Option<&CallableContracts>,
        cancel: &CancellationToken,
    ) -> Result<SignedModule, DefinitionReferenceError> {
        let mut declarations = self.declarations.with_imported_types(imported_types);
        let signatures = Arc::new(
            check_signatures(&self.lowered, &declarations, contracts, cancel)
                .map_err(|_| DefinitionReferenceError::Cancelled)?,
        );
        definition_registration::implementation_members(
            &self.lowered,
            &mut declarations,
            signatures.facts(),
            budget,
            cancel,
        )?;
        Ok(SignedModule {
            lowered: self.lowered.clone(),
            names: self.names.clone(),
            declarations,
            signatures,
            diagnostics: DiagnosticBuffer::new(),
        })
    }
}

pub(super) fn prepare_signatures(
    graph: &ModuleGraph,
    declared: &BTreeMap<FileId, ModuleEntry>,
    cache: Option<WorkspaceCache>,
    cancel: &CancellationToken,
) -> Result<(SignatureFacts, Option<PureSignatures>), AnalysisError> {
    let mut cache = cache;
    let replay = cache.as_ref().and_then(WorkspaceCache::signatures);
    let (surfaces, restored) = WorkspaceTypeSurfaces::prepare(
        declared.values().map(|file| &file.header),
        replay.as_ref().map(|pure| &pure.types),
        cancel,
    )?;
    let cached = match replay {
        Some(pure) if restored => {
            #[cfg(test)]
            cache.as_ref().unwrap().count_type_surfaces();
            Some(pure)
        }
        Some(_) => {
            // Equal input hashes are not permission to use dependent results if
            // the current declaration inventory cannot bind the pure templates.
            cache = None;
            None
        }
        None => None,
    };
    let mut pending = (cache.is_some() && cached.is_none())
        .then(|| -> Result<PureSignatures, Cancelled> {
            Ok(PureSignatures {
                types: surfaces.pure_surfaces(cancel)?,
                functions: HashMap::default(),
            })
        })
        .transpose()?;
    let mut reuse = SignatureReuse {
        type_surfaces: cached.is_some(),
        callable_contracts: 0,
    };
    let mut imported_types = HashMap::default();
    for (id, file) in declared.iter() {
        cancel.check()?;
        imported_types.insert(*id, surfaces.bindings(file.header.names.facts(), cancel)?);
    }
    let mut files = BTreeMap::new();
    let mut budget = graph.catalog.remaining_declarations();
    for (id, declaration) in declared.iter() {
        cancel.check()?;
        let imported = imported_types.remove(id).expect("declared type bindings");
        let identity = declaration.source().module_identity();
        let contracts = cached
            .as_ref()
            .and_then(|pure| pure.functions.get(identity));
        let signed =
            declaration
                .header
                .check_signatures(imported, &mut budget, contracts, cancel)?;
        reuse.callable_contracts += signed.signatures.facts().reused_callable_contracts;
        if let Some(pure) = &mut pending {
            pure.functions.insert(
                identity.clone(),
                CallableContracts::collect(
                    &signed.lowered.module,
                    &signed.declarations,
                    signed.signatures.facts(),
                    cancel,
                )?,
            );
        }
        files.insert(*id, signed);
    }
    let mut builder = CatalogBuilder::default();
    for file in files.values() {
        builder.add_module(
            &file.lowered,
            &file.declarations,
            file.signatures.facts(),
            cancel,
        )?;
    }
    let aggregates = builder.finish(graph, cancel)?;
    let workspace = aggregates.scope(cancel)?;
    let mut overlaps = ImplementationOverlapIndex::default();
    for file in files.values() {
        overlaps.add_module(file.lowered(), file.declarations(), &workspace, cancel)?;
    }
    let mut shared_valid = true;
    for (id, file) in &mut files {
        let visible = aggregates.for_module(file.source().module_identity(), cancel)?;
        let catalog = visible.scope(cancel)?;
        if let Some(signatures) = file.completed_signatures(&catalog, &mut overlaps, cancel)? {
            file.signatures = signatures;
        }
        let declaration = &declared[id];
        shared_valid &= declaration.parsed.physical_diagnostics().is_empty()
            && file.names.diagnostics().is_empty()
            && file.signatures.diagnostics().is_empty();
        file.diagnostics = declaration.diagnostics.clone();
        file.diagnostics
            .extend(file.signatures.diagnostics().iter().cloned());
    }
    cancel.check()?;
    #[cfg(test)]
    if let Some(cache) = &cache {
        cache.count_signatures(reuse.callable_contracts);
    }
    Ok((
        SignatureFacts {
            files,
            aggregates,
            shared_valid,
            cache,
            reuse,
        },
        pending,
    ))
}
