//! One immutable declaration inventory, with current source addresses bound on demand.

mod candidates;

use super::{
    ProjectView, SemanticDb, SignatureReuse,
    declarations::{
        DeclaredModule, DeclaredModules, ModuleEntry, ModuleEvidence, finish_declarations,
    },
    signatures::{SignatureFacts, SignedModule},
    source_preparation::{self, PreparedSource, SourcePreparer},
    views::ProjectData,
};
use crate::{
    AnalysisResult, aggregates::implementations::overlap::ImplementationOverlapIndex,
    analysis::error::AnalysisError, declarations::Declarations, typeck::ModuleSignatures,
    typed_imports::types::ImportedTypes,
};
use elsa::sync::FrozenMap;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_hir::{
    collections::PersistentMap,
    imports::{catalog::NamespaceCatalog, scope::DeclarationNames},
    lower::LoweredModule,
};
use kagari_source::{identity::FileId, source::SourceExtent, source_database::SourceSnapshot};
use std::{
    collections::BTreeMap,
    iter,
    ops::Index,
    sync::{Arc, Weak},
};

// Only the current source and its local signatures survive a subsequent edit.
// Keeping a ProjectView or a bound declaration here would retain old catalogs.
#[derive(Debug)]
struct Replacement {
    input: PreparedSource,
    signatures: Option<Arc<AnalysisResult<ModuleSignatures>>>,
}

#[derive(Debug)]
struct Projection {
    body_parent: Option<Weak<NamespaceCatalog>>,
    changed: PersistentMap<FileId, Replacement>,
    refreshed: PersistentMap<FileId, Arc<ModuleEvidence>>,
    catalog: Arc<NamespaceCatalog>,
    types: ImportedTypes,
}

#[derive(Debug)]
struct Bound<T> {
    projection: Arc<Projection>,
    rows: FrozenMap<FileId, Box<T>>,
    bind: fn(&T, &Projection) -> T,
}

/// A cold view owns its ordered rows. Edited views share that original
/// ordering and materialize only requested rows against the current graph.
#[derive(Debug)]
pub(crate) struct Rows<T> {
    base: Arc<BTreeMap<FileId, T>>,
    bound: Option<Box<Bound<T>>>,
}

impl<T> From<BTreeMap<FileId, T>> for Rows<T> {
    fn from(base: BTreeMap<FileId, T>) -> Self {
        Self {
            base: Arc::new(base),
            bound: None,
        }
    }
}

impl<T> Rows<T> {
    fn project(&self, projection: Arc<Projection>, bind: fn(&T, &Projection) -> T) -> Self {
        Self {
            base: self.base.clone(),
            bound: Some(Box::new(Bound {
                projection,
                rows: FrozenMap::default(),
                bind,
            })),
        }
    }

    pub(crate) fn get(&self, id: &FileId) -> Option<&T> {
        let Some(bound) = &self.bound else {
            return self.base.get(id);
        };
        if let Some(row) = bound.rows.get(id) {
            return Some(row);
        }
        let original = self.base.get(id)?;
        Some(bound.rows.insert_with(*id, || {
            observe::count("sema.bound_rows", 1);
            Box::new((bound.bind)(original, &bound.projection))
        }))
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &T> + Clone {
        self.iter().map(|(_, row)| row)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&FileId, &T)> + Clone {
        self.base
            .iter()
            .map(|(id, row)| (id, if self.bound.is_some() { &self[id] } else { row }))
    }

    pub(super) fn len(&self) -> usize {
        self.base.len()
    }

    #[cfg(test)]
    pub(super) fn keys(&self) -> impl Iterator<Item = &FileId> {
        self.base.keys()
    }

    pub(super) fn get_mut(&mut self, id: &FileId) -> Option<&mut T> {
        assert!(self.bound.is_none());
        Arc::get_mut(&mut self.base)?.get_mut(id)
    }
}

impl<T> Index<&FileId> for Rows<T> {
    type Output = T;

    fn index(&self, id: &FileId) -> &T {
        self.get(id).expect("known module")
    }
}

impl Rows<ModuleEntry> {
    pub(super) fn edited(&self, id: &FileId) -> bool {
        self.bound
            .as_ref()
            .is_some_and(|bound| bound.projection.refreshed.contains_key(id))
    }

    pub(super) fn prepared_sources(&self) -> impl Iterator<Item = PreparedSource> {
        self.base.iter().map(|(id, row)| {
            self.bound
                .as_ref()
                .and_then(|b| b.projection.changed.get(id))
                .map_or_else(|| row.prepared_source(), |r| r.input.clone())
        })
    }
}

impl Projection {
    fn bind(
        &self,
        module: &Arc<LoweredModule>,
        declarations: &Declarations,
        types: ImportedTypes,
    ) -> DeclaredModule {
        let edit = self.changed.get(&module.source.id());
        let lowered = edit.map_or(module, |r| &r.input.lowering.lowered);
        let unit = self
            .catalog
            .unit_for_lowering(lowered)
            .expect("current arena");
        let imports = self
            .catalog
            .imports_for_unit(&unit)
            .expect("projected imports")
            .clone();
        let names = DeclarationNames {
            items: imports.scope.clone(),
            imports,
            catalog: self.catalog.clone(),
        };
        let authored = match edit {
            Some(r) => r.input.authored.clone(),
            None => declarations.authored(),
        };
        let declarations = declarations.reproject(&names, authored, types);
        DeclaredModule {
            attributes: None,
            lowered: lowered.clone(),
            declarations,
            names: Arc::new(AnalysisResult {
                facts: names,
                diagnostics: Default::default(),
            }),
        }
    }
}

impl ModuleEntry {
    fn project(&self, projection: &Projection) -> Self {
        let edit = projection.changed.get(&self.source().id());
        let mut header = projection.bind(
            &self.header.lowered,
            &self.header.declarations,
            ImportedTypes::default(),
        );
        header.attributes = match edit {
            Some(r) => r.input.lowering.attributes.clone(),
            None => self.header.attributes.clone(),
        };
        Self {
            header,
            parsed: edit.map_or(&self.parsed, |r| &r.input.parsed).clone(),
            items_digest: edit.map_or(self.items_digest, |r| r.input.lowering.items_digest),
            has_header_errors: self.has_header_errors,
            diagnostics: self.diagnostics.clone(),
            checked: Default::default(),
            evidence: projection
                .refreshed
                .get(&self.source().id())
                .unwrap_or(&self.evidence)
                .clone(),
        }
    }
}

impl SignedModule {
    fn project(&self, projection: &Projection) -> Self {
        let header = projection.bind(&self.lowered, &self.declarations, projection.types.clone());
        let edit = projection.changed.get(&self.source().id());
        Self {
            lowered: header.lowered,
            names: header.names,
            declarations: header.declarations,
            signatures: edit
                .and_then(|r| r.signatures.as_ref())
                .unwrap_or(&self.signatures)
                .clone(),
            retained: if edit.is_none() {
                self.retained.clone()
            } else {
                None
            },
            diagnostics: self.diagnostics.clone(),
        }
    }
}

impl ProjectView {
    /// Retain declaration inputs for the next edit after handing checked
    /// bodies to the compiler. Never mutate a view visible to other readers.
    pub fn into_edit_base(mut self, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        cancel.check()?;
        if let Some(data) = Arc::get_mut(&mut self.0)
            && data.suppliers.is_empty()
        {
            // Disk hints belong to the completed check. Both the snapshot
            // and its signature workspace borrow that generation.
            data.session = None;
            if let Some(binding) = &mut data.modules.bound {
                binding.rows = FrozenMap::default();
            } else if let Some(base) = Arc::get_mut(&mut data.modules.base) {
                for entry in base.values_mut() {
                    cancel.check()?;
                    entry.checked.take();
                }
            }
            if let Some(facts) = data.signatures.get_mut() {
                if let Some(cache) = &mut facts.cache {
                    cache.session = None;
                }
                if let Some(binding) = &mut facts.files.bound {
                    binding.rows = FrozenMap::default();
                }
            }
        }
        Ok(self)
    }

    /// Only an immediate, proved block replacement preserves installed
    /// participation. A coalesced edit may compare to a different base.
    pub(crate) fn body_replacement(&self, previous: &Arc<NamespaceCatalog>) -> Option<FileId> {
        let parent = self
            .0
            .modules
            .bound
            .as_ref()?
            .projection
            .body_parent
            .as_ref()?;
        if !parent.ptr_eq(&Arc::downgrade(previous)) {
            return None;
        }
        let file = self.physical_sources().edited_file()?;
        // Inline siblings can move too. Constant imports carry the declaration
        // site of their owner, which needs ordinary rebinding after a move.
        if self
            .0
            .inline_modules
            .get(&file)
            .is_some_and(|ids| !ids.is_empty())
            || !self.0.modules[&file]
                .header
                .lowered
                .module
                .headers
                .consts
                .is_empty()
        {
            return None;
        }
        Some(file)
    }
}

impl SemanticDb {
    /// Prepare a document replacement. Only a direct projection from the
    /// previous view can use its address index. All other snapshots are
    /// authoritative inputs for ordinary preparation.
    pub fn snapshot_edit(
        &mut self,
        previous: &ProjectView,
        sources: SourceSnapshot,
        file: FileId,
        cancel: &CancellationToken,
    ) -> Result<ProjectView, AnalysisError> {
        cancel.check()?;
        let inputs = previous.inputs();
        let direct = sources.replaces_only(previous.physical_sources(), file)
            && inputs.parse_limits() == self.parse_limits
            && inputs.const_limits() == self.const_limits
            && inputs.max_semantic_diagnostics() == self.max_semantic_diagnostics
            && inputs.source_root() == self.source_root
            && previous.0.suppliers.is_empty()
            && previous.0.session.is_none();
        if direct && let Some(next) = self.edit_function(previous, &sources, file, cancel)? {
            return Ok(next);
        }
        observe::count("sema.edit_fallback", 1);
        let mut next = previous
            .capture_sources(cancel)?
            .snapshot(self, sources, cancel)?;
        if direct && let Some(data) = Arc::get_mut(&mut next.0) {
            candidates::reuse(previous, data, file, cancel)?;
        }
        Ok(next)
    }

    fn edit_function(
        &mut self,
        previous: &ProjectView,
        sources: &SourceSnapshot,
        file: FileId,
        cancel: &CancellationToken,
    ) -> Result<Option<ProjectView>, AnalysisError> {
        let old = &previous.0;
        let facts = old.signatures.get();
        if old.has_declaration_errors
            || facts.is_some_and(|facts| !facts.shared_valid || facts.cache.is_none())
        {
            return Ok(None);
        }
        let source = sources.file(file).expect("replacement file");
        if !matches!(source.extent(), SourceExtent::Whole) {
            return Ok(None);
        }
        let prepared = source_preparation::prepare_active_sources(
            SourcePreparer {
                inline_ids: &mut self.inline_ids,
                limits: self.parse_limits,
                prior: None,
                invalid_children: None,
            },
            &mut self.source_cache,
            sources,
            iter::once(source),
            cancel,
        );
        self.source_cache.finish_prepare(sources.files().len());
        let prepared = prepared?;
        if prepared.len() != 1 + old.inline_modules.get(&file).map_or(0, Vec::len) {
            return Ok(None);
        }
        for (id, after) in &prepared {
            cancel.check()?;
            let Some(before) = old.modules.get(id) else {
                return Ok(None);
            };
            if before.parsed.physical().source().id() != file
                || !before.diagnostics.is_empty()
                || !after.parsed.physical_diagnostics().is_empty()
            {
                observe::count("sema.edit_changed_inputs", 1);
                return Ok(None);
            }
        }
        let edits = prepared.iter().map(|(id, after)| {
            (
                old.modules[id].header.lowered.as_ref(),
                after.lowering.lowered.as_ref(),
            )
        });
        let Some((graph, contract)) = old.graph.rebind_functions(edits, cancel)? else {
            return Ok(None);
        };
        for (id, after) in &prepared {
            if old.modules[id].items_digest != after.lowering.items_digest
                && contract
                    .as_ref()
                    .is_none_or(|change| change.target.unit.file != *id)
            {
                return Ok(None);
            }
        }
        let (graph, declared) = finish_declarations(prepared, graph, cancel)?;
        let entries = declared.entries;
        for (id, new) in &entries {
            if !new.diagnostics.is_empty()
                || new.header.declarations.derived_impls().next().is_some()
                || new.header.declarations.implementation_ids()
                    != old.modules[id].header.declarations.implementation_ids()
            {
                return Ok(None);
            }
        }
        let prior = old.modules.bound.as_ref();
        let mut changed = prior
            .map(|b| b.projection.changed.clone())
            .unwrap_or_default();
        let mut refreshed = prior
            .map(|b| b.projection.refreshed.clone())
            .unwrap_or_default();
        let mut invalidated: Vec<_> = entries.keys().copied().collect();
        let mut cache = facts.and_then(|facts| facts.cache.clone());
        if let Some(change) = &contract {
            let target = change.target;
            let Some(cache) = &mut cache else {
                return Ok(None);
            };
            let entry = &entries[&target.unit.file];
            let Some(id) = graph.catalog.source_definition(&target) else {
                return Ok(None);
            };
            cache.revised.insert_mut(id.clone(), entry.items_digest);
            invalidated.extend_from_slice(&change.readers);
            observe::count("sema.signature_readers", invalidated.len() - entries.len());
        }
        for &id in &invalidated {
            cancel.check()?;
            refreshed.insert_mut(id, Arc::default());
        }
        let mut types = ImportedTypes::default();
        let mut signed = BTreeMap::new();
        if let Some(facts) = facts {
            let first = &facts.files[&file];
            types = first
                .declarations
                .imported_types()
                .rebind(entries.values().map(|e| &e.header), cancel)?;
            for (id, entry) in &entries {
                cancel.check()?;
                let current = entry
                    .header
                    .check_signatures(types.clone(), None, None, cancel)?;
                if !current.signatures.diagnostics().is_empty() {
                    return Ok(None);
                }
                signed.insert(*id, current);
            }
        }
        for (&id, entry) in &entries {
            changed.insert_mut(
                id,
                Replacement {
                    input: entry.prepared_source(),
                    signatures: signed.get(&id).map(|s| s.signatures.clone()),
                },
            );
        }
        let projection = Arc::new(Projection {
            body_parent: contract
                .is_none()
                .then(|| Arc::downgrade(&old.graph.catalog)),
            changed,
            refreshed,
            catalog: graph.catalog.clone(),
            types,
        });
        let mut data = ProjectData::new(
            self.inputs(),
            sources.clone(),
            graph,
            DeclaredModules::default(),
            self.semantic_cache.clone(),
            None,
        );
        data.modules = old
            .modules
            .project(projection.clone(), ModuleEntry::project);
        data.inline_modules = old.inline_modules.clone();
        if let Some(facts) = facts {
            let Some(aggregates) = facts.aggregates.rebind(signed.values(), cancel)? else {
                return Ok(None);
            };
            if let Some(change) = &contract {
                let module = signed
                    .get_mut(&change.target.unit.file)
                    .expect("signed replacement");
                let visible = aggregates.for_module(module.source().module_identity(), cancel)?;
                let scope = visible.scope(cancel)?;
                // No impl changed. Revalidate the edited signature against
                // the same coherent declarations, including its type bounds.
                if module
                    .completed_signatures(
                        &scope,
                        &mut ImplementationOverlapIndex::default(),
                        cancel,
                    )?
                    .is_some()
                {
                    return Ok(None);
                }
            }
            data.signatures = SignatureFacts {
                files: facts.files.project(projection, SignedModule::project),
                aggregates,
                shared_valid: true,
                callables: facts.callables,
                cache: cache.map(|mut cache| {
                    cache.cache = self.semantic_cache.clone();
                    cache
                }),
                reuse: SignatureReuse {
                    type_surfaces: true,
                    callable_contracts: facts.callables
                        - signed
                            .values()
                            .map(|s| s.signatures.facts().functions().len())
                            .sum::<usize>(),
                },
            }
            .into();
            data.root_check = previous.root_check_after_edit(invalidated, cancel)?;
        }
        cancel.check()?;
        observe::count(
            if contract.is_some() {
                "sema.signature_edits"
            } else {
                "sema.body_edits"
            },
            1,
        );
        Ok(Some(ProjectView(Arc::new(data))))
    }
}
