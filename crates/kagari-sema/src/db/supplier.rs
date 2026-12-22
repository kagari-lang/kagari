//! Process-local checked package inputs. Only exact retained source arenas may
//! supply typed bodies. Imports, visible implementations and source references
//! always belong to the receiving projection.

use super::{
    ProjectView, SemanticDb, SourceReuse, persistence::BodySession, signatures::SignatureFacts,
    source_preparation::PreparedSource,
};
use crate::{
    AnalysisResult, AnalyzedModule,
    analysis::{error::AnalysisError, inputs::AnalysisInputs},
    program::CheckedProgram,
    resolver::resolved::LexicalNames,
    semantic::body::ModuleFacts,
    typeck::ModuleSignatures,
    typed_imports::{
        constants::ImportedConstants, functions::ImportedFunctions, statics::ImportedStatics,
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId, definition::DefinitionId},
    observe,
};
use kagari_hir::collections::{HashMap, HashSet};
use kagari_source::{
    identity::FileId, package::PackageScope, source::SourceFile, source_database::SourceSnapshot,
};
use std::{
    collections::BTreeMap,
    ptr,
    sync::{Arc, Weak},
};

#[cfg(test)]
mod tests;

/// One completely checked package, detached from its producer's workspace.
/// The supplier retains its own physical inputs and typed implementations.
/// It has no executable admission, provider authority or foreign catalog.
#[derive(Debug)]
pub struct CheckedSupplier {
    owner: PackageId,
    documents: BTreeMap<ModuleIdentity, Document>,
    modules: BTreeMap<FileId, SupplierModule>,
    evidence: Arc<Evidence>,
}

#[derive(Debug)]
struct Document {
    source: Arc<SourceFile>,
    logical: Vec<PreparedSource>,
}

#[derive(Debug)]
pub(super) struct SupplierModule {
    lexical: LexicalNames,
    pub(super) signatures: Arc<AnalysisResult<ModuleSignatures>>,
    pub(super) typed: ModuleFacts,
    imported_constants: ImportedConstants,
}

/// One batch can supply many siblings or a diamond. Retain one dependency
/// projection per batch, with weak references even to installed provider files.
#[derive(Debug)]
struct Evidence {
    root: PackageId,
    inputs: Arc<AnalysisInputs>,
    packages: HashMap<PackageId, Package>,
}

#[derive(Debug, Default)]
struct Package {
    scope: Option<PackageScope>,
    sources: Vec<(FileId, Weak<SourceFile>)>,
    checked: Vec<Member>,
    users: HashSet<PackageId>,
}

#[derive(Debug)]
struct Member {
    identity: ModuleIdentity,
    file: FileId,
    dependencies: Vec<ModuleIdentity>,
    implementations: Vec<DefinitionId>,
}

impl CheckedSupplier {
    /// Detach requested package owners in one walk over a checked closure.
    /// Returns no entry for partial packages, diagnostics, catalog-relative
    /// names or mismatched source inputs. Cancellation discards the batch.
    pub fn capture<'a>(
        program: &CheckedProgram,
        owners: impl IntoIterator<Item = &'a PackageId>,
        reuse: &SourceReuse,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<PackageId, Self>, Cancelled> {
        let _stage = observe::span("sema.supplier_capture");
        cancel.check()?;
        let mut requests = BTreeMap::new();
        for owner in owners {
            cancel.check()?;
            requests.insert(owner.clone(), BTreeMap::new());
        }
        if requests.is_empty()
            || !reuse
                .catalog
                .ptr_eq(&Arc::downgrade(&program.root().names.catalog))
        {
            return Ok(BTreeMap::new());
        }
        let physical = &reuse.sources;
        let mut packages = HashMap::<PackageId, Package>::default();
        // Follow effective scopes (including unused aliases and the prelude)
        // as well as checked participation edges. Visit each owner once, even
        // in cycles. A producer's private importers cannot affect its suppliers.
        let mut members = HashMap::default();
        for module in program.modules() {
            cancel.check()?;
            let owner = module.lowered.source.module_identity().package();
            members.entry(owner).or_insert_with(Vec::new).push(module);
        }
        requests.retain(|owner, _| members.contains_key(owner));
        let mut pending = requests.keys().cloned().collect::<Vec<_>>();
        let mut visited = HashSet::default();
        while let Some(owner) = pending.pop() {
            cancel.check()?;
            if !visited.insert(owner.clone()) {
                continue;
            }
            let scope = physical.packages().scope(&owner);
            let mut dependencies = HashSet::default();
            if let Some(scope) = scope {
                for dependency in scope
                    .dependency_aliases
                    .values()
                    .chain(scope.prelude.iter().map(ModuleIdentity::package))
                {
                    cancel.check()?;
                    dependencies.insert(dependency);
                }
            }
            let package = packages.entry(owner.clone()).or_default();
            package.scope = scope.cloned();
            for module in members.remove(&owner).unwrap_or_default() {
                cancel.check()?;
                let source = &module.lowered.source;
                let identity = source.module_identity();
                let file = source.id();
                let edges = program.dependencies(identity).expect("checked member");
                for edge in edges {
                    cancel.check()?;
                    dependencies.insert(edge.package());
                }
                let mut implementations = Vec::new();
                for id in module.declarations.implementation_ids() {
                    cancel.check()?;
                    implementations.push(id.clone());
                }
                package.checked.push(Member {
                    identity: identity.clone(),
                    file,
                    dependencies: edges.to_vec(),
                    implementations,
                });
                if let Some(modules) = requests.get_mut(&owner) {
                    if program.diagnostics.contains(&file)
                        || !module.signatures.diagnostics().is_empty()
                    {
                        requests.remove(&owner);
                        continue;
                    }
                    let Some(lexical) = module.names.detached() else {
                        requests.remove(&owner);
                        continue;
                    };
                    modules.insert(
                        file,
                        SupplierModule {
                            lexical: lexical.clone(),
                            signatures: module.signatures.clone(),
                            typed: module.typed.clone(),
                            imported_constants: module.imported_constants.clone(),
                        },
                    );
                }
            }
            for dependency in dependencies {
                cancel.check()?;
                if dependency != &owner {
                    let entry = packages.entry(dependency.clone()).or_default();
                    entry.users.insert(owner.clone());
                    pending.push(dependency.clone());
                }
            }
        }
        for source in physical.files() {
            cancel.check()?;
            if let Some(package) = packages.get_mut(source.module_identity().package()) {
                package.sources.push((source.id(), Arc::downgrade(source)));
            }
        }
        observe::count("sema.supplier_packages", packages.len());
        let evidence = Arc::new(Evidence {
            root: program
                .root()
                .lowered
                .source
                .module_identity()
                .package()
                .clone(),
            inputs: reuse.inputs.clone(),
            packages,
        });
        let mut result = BTreeMap::new();
        'candidate: for (owner, modules) in requests {
            cancel.check()?;
            if modules.is_empty() {
                continue;
            }
            let mut documents = BTreeMap::new();
            let mut count = 0;
            for &(file, _) in &evidence.packages[&owner].sources {
                cancel.check()?;
                let source = physical.file(file).expect("captured document");
                // Independently supplied inline extents are indexed by their
                // originating physical document. They cannot supply that file.
                if source.inline_range().is_some() {
                    continue 'candidate;
                }
                let Some(logical) = reuse.documents.get(&file) else {
                    continue 'candidate;
                };
                for item in logical {
                    cancel.check()?;
                    if !modules.contains_key(&item.lowering.lowered.source.id()) {
                        continue 'candidate;
                    }
                    count += 1;
                }
                documents.insert(
                    source.module_identity().clone(),
                    Document {
                        source: source.clone(),
                        logical: logical.clone(),
                    },
                );
            }
            if count == modules.len() {
                result.insert(
                    owner.clone(),
                    Self {
                        owner,
                        documents,
                        modules,
                        evidence: evidence.clone(),
                    },
                );
            }
        }
        cancel.check()?;
        Ok(result)
    }

    /// Own physical files in module order, with the package root first.
    /// Inline modules share their physical document.
    pub fn documents(&self) -> impl Iterator<Item = &Arc<SourceFile>> {
        self.documents.values().map(|document| &document.source)
    }
}

impl Evidence {
    /// Compute reverse invalidation once for the batch. Effective scopes fix
    /// name lookup including negative alias reads. Exact source membership and
    /// direct participation edges fix the transitive set of visible impls.
    fn invalidate(
        &self,
        view: &ProjectView,
        counts: &HashMap<&PackageId, usize>,
        cancel: &CancellationToken,
    ) -> Result<HashSet<PackageId>, Cancelled> {
        let mut invalid = HashSet::default();
        let mut work = Vec::new();
        for (owner, package) in &self.packages {
            cancel.check()?;
            if !package.matches(
                owner,
                owner == &self.root,
                view,
                counts.get(owner).copied().unwrap_or(0),
                cancel,
            )? {
                invalid.insert(owner.clone());
                work.push(owner);
            }
        }
        while let Some(owner) = work.pop() {
            for user in &self.packages[owner].users {
                cancel.check()?;
                if invalid.insert(user.clone()) {
                    work.push(user);
                }
            }
        }
        Ok(invalid)
    }
}

impl Package {
    fn matches(
        &self,
        owner: &PackageId,
        producer_root: bool,
        view: &ProjectView,
        count: usize,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let physical = view.physical_sources();
        let current = physical.packages().scope(owner);
        // Publishing the producer assigns its own unit key. Its effective
        // imports and all selected dependency keys still have to match.
        if self.scope.as_ref() != current
            && !(producer_root
                && self.scope.as_ref().zip(current).is_some_and(|(old, new)| {
                    old.dependency_aliases == new.dependency_aliases && old.prelude == new.prelude
                }))
        {
            return Ok(false);
        }
        if count != self.sources.len() {
            return Ok(false);
        }
        for (file, old) in &self.sources {
            cancel.check()?;
            if physical
                .file(*file)
                .is_none_or(|source| !old.ptr_eq(&Arc::downgrade(source)))
            {
                return Ok(false);
            }
        }
        for member in &self.checked {
            cancel.check()?;
            let Some(node) = view.module_graph().node(&member.identity) else {
                return Ok(false);
            };
            let Some(module) = view.module(member.file) else {
                return Ok(false);
            };
            let implementations = module.declarations().implementation_ids();
            if node.file != member.file
                || node.dependencies() != member.dependencies
                || module.identity() != &member.identity
                || !module.declaration_diagnostics().is_empty()
                || implementations.len() != member.implementations.len()
            {
                return Ok(false);
            }
            for (id, expected) in implementations.iter().zip(&member.implementations) {
                cancel.check()?;
                if id != expected {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

impl SemanticDb {
    /// Prepare a fresh projection, reusing exact checked packages when possible.
    /// Stale, conflicting and incomplete inputs take the normal analysis path.
    /// Preparation and cancellation errors discard the unpublished view.
    pub fn snapshot_with_suppliers(
        &mut self,
        sources: SourceSnapshot,
        suppliers: &[&CheckedSupplier],
        session: Option<&BodySession>,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, AnalysisError> {
        let _stage = observe::span("sema.supplier_snapshot");
        cancel.check()?;
        let mut unique = BTreeMap::new();
        for &supplier in suppliers {
            cancel.check()?;
            unique
                .entry(&supplier.owner)
                .and_modify(|old| *old = None)
                .or_insert(Some(supplier));
        }
        let mut documents = HashMap::default();
        let mut batches = HashMap::<_, Vec<_>>::default();
        for supplier in unique.into_values().flatten() {
            cancel.check()?;
            let inputs = &supplier.evidence.inputs;
            if inputs.parse_limits() != self.parse_limits
                || inputs.const_limits() != self.const_limits
                || inputs.max_semantic_diagnostics() != self.max_semantic_diagnostics
            {
                continue;
            }
            for doc in supplier.documents.values() {
                cancel.check()?;
                if sources
                    .file(doc.source.id())
                    .is_some_and(|source| Arc::ptr_eq(source, &doc.source))
                {
                    documents.insert(doc.source.id(), doc.logical.clone());
                }
            }
            batches
                .entry(Arc::as_ptr(&supplier.evidence))
                .or_default()
                .push(supplier);
        }
        if documents.is_empty() {
            return self.snapshot_with_session(sources, session, cancel);
        }
        // Exact parse/lowering reuse is independent of package eligibility.
        // The ordinary import solver always sees the entire current projection.
        let prior = SourceReuse {
            inputs: self.inputs(),
            sources: sources.clone(),
            documents: Arc::new(documents),
            catalog: Weak::new(),
        };
        let mut view = self.prepare_snapshot(sources, session, Some(&prior), None, cancel)?;
        drop(prior);
        let mut counts = HashMap::default();
        for file in view.physical_sources().files() {
            cancel.check()?;
            *counts.entry(file.module_identity().package()).or_default() += 1;
        }
        let mut eligible = BTreeMap::new();
        for batch in batches.into_values() {
            let invalid = batch[0].evidence.invalidate(&view, &counts, cancel)?;
            'candidate: for supplier in batch {
                cancel.check()?;
                if invalid.contains(&supplier.owner) {
                    continue;
                }
                for doc in supplier.documents.values() {
                    for prepared in &doc.logical {
                        cancel.check()?;
                        let old = &prepared.lowering.lowered;
                        if view
                            .module(old.source.id())
                            .is_none_or(|m| !ptr::eq(m.lowered(), old.as_ref()))
                        {
                            continue 'candidate;
                        }
                    }
                }
                eligible.extend(supplier.modules.iter().map(|(&id, value)| (id, value)));
            }
        }
        view.bind_suppliers(&eligible, cancel)?;
        cancel.check()?;
        Ok(view)
    }
}

impl SupplierModule {
    pub(super) fn bind(
        &self,
        id: FileId,
        signatures: &SignatureFacts,
        cancel: &CancellationToken,
    ) -> Result<AnalysisResult<AnalyzedModule>, Cancelled> {
        let signed = &signatures.files[&id];
        let names = self.lexical.bind(signed.names.facts());
        let declarations = signed
            .declarations
            .with_bindings(&signed.lowered, &names, cancel);
        cancel.check()?;
        let imports = &names.imports;
        // Callable and static sites include catalog-specific source units.
        // Constant sites contain canonical identities and exact file spans only.
        let imported_functions =
            ImportedFunctions::bindings(&signatures.files, imports.foreign_sources(), cancel)?;
        let imported_statics =
            ImportedStatics::bindings(&signatures.files, imports.foreign_sources(), cancel)?;
        let aggregates = signatures
            .aggregates
            .for_module(signed.source().module_identity(), cancel)?;
        Ok(AnalysisResult {
            diagnostics: Default::default(),
            facts: AnalyzedModule {
                source_diagnostics: Arc::default(),
                aggregates,
                lowered: signed.lowered.clone(),
                names,
                declarations,
                signatures: signed.signatures.clone(),
                imported_functions,
                imported_statics,
                imported_constants: self.imported_constants.clone(),
                typed: self.typed.clone(),
            },
        })
    }
}
