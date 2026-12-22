//! Shared signature contracts and request-local constant prerequisites.
use super::{
    SignatureReuse,
    declarations::{DeclaredModule, ModuleEntry},
    semantic_cache::{Fingerprint, WorkspaceCache},
    supplier::SupplierModule,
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
    program::CheckedProgram,
    semantic::{body::ModuleFacts, signatures::BodySignatures},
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
    observe,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::item::function::FunctionKind,
    imports::{ModuleGraph, scope::DeclarationNames},
    lower::LoweredModule,
};
use kagari_source::{diagnostic::Diagnostic, identity::FileId, source::SourceFile};
use std::{collections::BTreeMap, mem, sync::Arc};

pub(super) mod body_environment;
mod containment;

#[cfg(test)]
mod tests;

/// Signatures and expanded declaration identities bound to the same lowering as the header.
#[derive(Debug)]
pub(crate) struct SignedModule {
    pub(crate) lowered: Arc<LoweredModule>,
    pub(crate) names: Arc<AnalysisResult<DeclarationNames>>,
    pub(crate) declarations: Declarations,
    pub(crate) signatures: Arc<AnalysisResult<ModuleSignatures>>,
    retained: Option<Arc<BodySignatures>>,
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
    pub(crate) shared_valid: bool,
    pub(super) cache: Option<WorkspaceCache>,
    pub(super) reuse: SignatureReuse,
}

/// Canonical workspace signature inputs. Source sites and the current catalog are
/// built independently even when refinement and type resolution can be replayed.
#[derive(Debug)]
pub(super) struct PureSignatures {
    types: PureTypeSurfaces,
    modules: HashMap<ModuleIdentity, PureModuleSignatures>,
}

#[derive(Debug)]
struct PureModuleSignatures {
    callables: CallableContracts,
    // The validation produced no diagnostics from the exact workspace headers.
    validated: bool,
}

impl SignatureFacts {
    pub(crate) fn workspace(&self) -> Option<Fingerprint> {
        self.cache.as_ref().map(|cache| cache.key)
    }

    /// A body edit preserves the exact header inventory and visible packages.
    /// Local type references in a replaced arena still need fresh signatures.
    pub(super) fn rebind_edit(
        &self,
        declared: &BTreeMap<FileId, ModuleEntry>,
        changed: &[FileId],
        cache: WorkspaceCache,
        graph: &ModuleGraph,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, AnalysisError> {
        let _stage = observe::span("sema.rebind_signatures");
        let Some(&first) = changed.first() else {
            return Ok(None);
        };
        let mut aggregate_edit = false;
        for id in changed {
            let header = &declared[id].header;
            if header.declarations.derived_impls().next().is_some() {
                return Ok(None);
            }
            let items = &header.lowered.module.headers;
            aggregate_edit |= !items.structs.is_empty()
                || !items.enums.is_empty()
                || !items.native_types.is_empty()
                || !items.traits.is_empty()
                || !items.type_aliases.is_empty()
                || !items.impls.is_empty();
        }
        let imports = if aggregate_edit {
            let replay = cache.signatures();
            let (surfaces, _) = WorkspaceTypeSurfaces::prepare(
                declared.values().map(|file| &file.header),
                replay.as_ref().map(|pure| &pure.types),
                cancel,
            )?;
            surfaces.imported_types()
        } else {
            self.files[&first].declarations.imported_types().clone()
        };
        let mut files = BTreeMap::new();
        let mut reuse = SignatureReuse {
            type_surfaces: !aggregate_edit,
            callable_contracts: 0,
        };
        for (&id, entry) in declared {
            cancel.check()?;
            let old = &self.files[&id];
            let header = &entry.header;
            let signed = if Arc::ptr_eq(&header.lowered, &old.lowered) {
                reuse.callable_contracts += old.signatures.facts().functions().len();
                SignedModule {
                    lowered: old.lowered.clone(),
                    names: header.names.clone(),
                    declarations: header
                        .declarations
                        .rebind_contracts(&old.declarations, imports.clone()),
                    signatures: old.signatures.clone(),
                    retained: old.retained.clone(),
                    diagnostics: entry.diagnostics.clone(),
                }
            } else {
                let signed = header.check_signatures(imports.clone(), None, None, cancel)?;
                if !signed.signatures.diagnostics().is_empty() {
                    return Ok(None);
                }
                signed
            };
            files.insert(id, signed);
        }
        let aggregates = if aggregate_edit {
            build_catalog(graph, declared, &mut files, cancel)?
        } else {
            self.aggregates.clone()
        };
        Ok(Some(Self {
            files,
            aggregates,
            shared_valid: true,
            cache: Some(cache),
            reuse,
        }))
    }
}

impl SignedModule {
    fn validation_depends_only_on_workspace_headers(&self) -> bool {
        let headers = &self.lowered.module.headers;
        let local_function = headers
            .functions
            .iter()
            .any(|function| matches!(function.kind, FunctionKind::Local { .. }));
        let local_static = headers.statics.iter().any(|item| item.owner.is_some());
        self.signatures.diagnostics().is_empty() && !local_function && !local_static
    }

    /// Validates signature contracts that require all modules' aggregate declarations to exist.
    fn completed_signatures(
        &mut self,
        aggregates: &CatalogView<'_>,
        overlaps: &mut ImplementationOverlapIndex<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<Arc<AnalysisResult<ModuleSignatures>>>, Cancelled> {
        cancel.check()?;
        if !self.lowered.source.module_identity().within_path_limit() {
            return Ok(None);
        }
        let mut diagnostics = mem::take(&mut self.diagnostics);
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
        overlaps.diagnose(
            aggregates,
            &self.lowered.source,
            &self.declarations,
            &mut diagnostics,
            cancel,
        )?;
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

/// Exact lowering and visible contracts were established by the update or supplier owner.
#[derive(Clone, Copy)]
pub(crate) struct RetainedSignatures<'a> {
    signatures: &'a Arc<AnalysisResult<ModuleSignatures>>,
    typed: &'a ModuleFacts,
}

impl DeclaredModule {
    /// Checks signatures against this request's declarations and imported types.
    pub(crate) fn check_signatures(
        &self,
        imported_types: ImportedTypes,
        contracts: Option<&CallableContracts>,
        prior: Option<RetainedSignatures<'_>>,
        cancel: &CancellationToken,
    ) -> Result<SignedModule, DefinitionReferenceError> {
        let mut declarations = self.declarations.with_imported_types(imported_types);
        let signatures = match prior {
            Some(old) => Arc::clone(old.signatures),
            None => Arc::new(
                check_signatures(&self.lowered, &declarations, contracts, cancel)
                    .map_err(|_| DefinitionReferenceError::Cancelled)?,
            ),
        };
        definition_registration::implementation_members(
            &self.lowered,
            &mut declarations,
            signatures.facts(),
            cancel,
        )?;
        Ok(SignedModule {
            lowered: self.lowered.clone(),
            names: self.names.clone(),
            declarations,
            signatures,
            retained: prior.map(|old| Arc::clone(&old.typed.signatures)),
            diagnostics: DiagnosticBuffer::new(),
        })
    }
}

pub(super) fn prepare_signatures(
    graph: &ModuleGraph,
    declared: &BTreeMap<FileId, ModuleEntry>,
    cache: Option<WorkspaceCache>,
    baseline: Option<&CheckedProgram>,
    suppliers: Option<&BTreeMap<FileId, &SupplierModule>>,
    cancel: &CancellationToken,
) -> Result<(SignatureFacts, Option<PureSignatures>), AnalysisError> {
    let _stage = observe::span("sema.signatures");
    let mut cache = cache;
    let replay = cache.as_ref().and_then(WorkspaceCache::signatures);
    let surfaces_stage = observe::span("sema.type_surfaces");
    let (surfaces, restored) = WorkspaceTypeSurfaces::prepare(
        declared.values().map(|file| &file.header),
        replay.as_ref().map(|pure| &pure.types),
        cancel,
    )?;
    drop(surfaces_stage);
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
                modules: HashMap::default(),
            })
        })
        .transpose()?;
    let mut reuse = SignatureReuse {
        type_surfaces: cached.is_some(),
        callable_contracts: 0,
    };
    let imported_types = surfaces.imported_types();
    let mut files = BTreeMap::new();
    let mut needs_validation = HashSet::default();
    for (id, declaration) in declared.iter() {
        cancel.check()?;
        let identity = declaration.source().module_identity();
        let replay = cached.as_ref().and_then(|pure| pure.modules.get(identity));
        let prior = baseline
            .zip(cache.as_ref())
            .and_then(|(old, _)| old.signature_owner(&declaration.header.lowered))
            .map(|old| RetainedSignatures {
                signatures: &old.signatures,
                typed: &old.typed,
            });
        let supplied = suppliers
            .and_then(|files| files.get(id))
            .map(|old| RetainedSignatures {
                signatures: &old.signatures,
                typed: &old.typed,
            });
        let signed = declaration.header.check_signatures(
            imported_types.clone(),
            replay.map(|replayed| &replayed.callables),
            prior.or(supplied),
            cancel,
        )?;
        // The workspace key excludes local function and static declarations.
        // Other completed contracts use exactly the rebound workspace headers.
        if prior.is_none()
            && (!replay.is_some_and(|replayed| replayed.validated)
                || !signed.validation_depends_only_on_workspace_headers())
        {
            needs_validation.insert(*id);
        }
        reuse.callable_contracts += if prior.is_some() || supplied.is_some() {
            signed.signatures.facts().functions().len()
        } else {
            signed.signatures.facts().reused_callable_contracts
        };
        if let Some(pure) = &mut pending {
            pure.modules.insert(
                identity.clone(),
                PureModuleSignatures {
                    callables: CallableContracts::collect(
                        &signed.lowered.module,
                        &signed.declarations,
                        signed.signatures.facts(),
                        cancel,
                    )?,
                    validated: prior.is_some()
                        && signed.validation_depends_only_on_workspace_headers(),
                },
            );
        }
        files.insert(*id, signed);
    }
    observe::count("sema.callable_hits", reuse.callable_contracts);
    observe::count("sema.signature_validations", needs_validation.len());
    let aggregates = build_catalog(graph, declared, &mut files, cancel)?;
    let mut overlaps = ImplementationOverlapIndex::default();
    if !needs_validation.is_empty() {
        let workspace = aggregates.scope(cancel)?;
        containment::validate(
            &aggregates,
            &workspace,
            &mut files,
            &needs_validation,
            cancel,
        )?;
        for file in files.values() {
            overlaps.add_module(file.lowered(), file.declarations(), &workspace, cancel)?;
        }
    }
    let _validation = observe::span("sema.validate");
    let mut shared_valid = true;
    for (id, file) in &mut files {
        cancel.check()?;
        if needs_validation.contains(id) || !file.diagnostics.is_empty() {
            let identity = declared[id].source().module_identity();
            let visible = aggregates.for_module(identity, cancel)?;
            let catalog = visible.scope(cancel)?;
            if let Some(signatures) = file.completed_signatures(&catalog, &mut overlaps, cancel)? {
                file.signatures = signatures;
            } else if let Some(pure) = &mut pending
                && file.validation_depends_only_on_workspace_headers()
            {
                pure.modules
                    .get_mut(identity)
                    .expect("prepared module contracts")
                    .validated = true;
            }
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

fn build_catalog(
    graph: &ModuleGraph,
    declared: &BTreeMap<FileId, ModuleEntry>,
    files: &mut BTreeMap<FileId, SignedModule>,
    cancel: &CancellationToken,
) -> Result<AggregateCatalog, AnalysisError> {
    let _catalog = observe::span("sema.catalog");
    let mut builder = CatalogBuilder::default();
    let mut derived = Vec::new();
    for (id, file) in files {
        // Two source units for one logical module have no shared occurrence
        // space. Keep their import diagnostics but publish neither inventory.
        if graph
            .catalog
            .source_unit(file.source().module_identity())
            .is_none()
        {
            continue;
        }
        builder.add_module(
            &file.lowered,
            &file.declarations,
            &file.signatures,
            declared[id].has_header_errors,
            cancel,
        )?;
        if file.declarations.derived_impls().next().is_some() {
            derived.push((&declared[id].header.declarations, file));
        }
    }
    for (source, signed) in &mut derived {
        builder.add_derived(
            source,
            &mut signed.declarations,
            &mut signed.diagnostics,
            cancel,
        )?;
    }
    let mut aggregates = builder.finish(graph, cancel)?;
    if !derived.is_empty() {
        aggregates.seal_derived(
            derived
                .into_iter()
                .map(|(source, signed)| (&signed.lowered.module, source, &mut signed.diagnostics)),
            cancel,
        )?;
    }
    Ok(aggregates)
}
