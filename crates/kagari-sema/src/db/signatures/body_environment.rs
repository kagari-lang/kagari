//! Current resolver environments and their per-owner constant prerequisites.

use crate::{
    aggregates::{AggregateCatalog, CatalogView, candidates::CandidateReads},
    analysis::error::AnalysisError,
    db::{
        semantic_cache::{BodyReuse, Fingerprint, SemanticHash, WorkspaceCache},
        signatures::{SignatureFacts, SignedModule},
    },
    resolver::{resolve::BodyResolver, resolved::ResolvedName},
    semantic::{body::ModuleFacts, selection::BodySelection, signatures::BodySignatures},
    typeck::{
        BodyInputs,
        check::{check_bodies_controlled, prepare_body_signatures},
        const_budget::ConstLimits,
        constant_facts::{CheckedConstants, OwnerConstants, PureConstants},
        table::persistent,
    },
    typed_imports::{
        constants::ImportedConstants, functions::ImportedFunctions, statics::ImportedStatics,
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{ids::BodyOwner, item::function::FunctionKind},
    imports::{SourceDeclRef, SourceItem},
};
use kagari_source::identity::FileId;
use std::{mem, sync::Arc};

impl SignedModule {
    fn accessible_constants(
        &self,
        aggregates: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<HashSet<SourceDeclRef>, Cancelled> {
        let names = &self.names.facts;
        let mut constants = HashSet::default();
        for source in names.imports.foreign_sources() {
            cancel.check()?;
            if matches!(source.item, SourceItem::Const(_)) {
                constants.insert(source);
            }
        }
        if let Some(importer) = names.items.source_unit() {
            for (_, member) in aggregates.inherent_consts() {
                cancel.check()?;
                if member.source.unit != *importer
                    && names
                        .catalog
                        .allows(member.visibility, &member.source.unit, importer)
                {
                    constants.insert(member.source);
                }
            }
        }
        cancel.check()?;
        Ok(constants)
    }

    pub(super) fn constant_key(
        &self,
        workspace: &WorkspaceCache,
        limits: ConstLimits,
        cancel: &CancellationToken,
    ) -> Result<Option<Fingerprint>, Cancelled> {
        let module = &self.lowered.module;
        if !workspace.revised.is_empty() && !module.headers.consts.is_empty() {
            return Ok(None);
        }
        let mut hash = SemanticHash::new("kagari sema ordered constants v1");
        hash.number(module.headers.consts.len());
        let mut seen = HashSet::default();
        for item in &module.headers.consts {
            cancel.check()?;
            let Some(id) = self.declarations.definition(ResolvedName::Const(item.id)) else {
                return Ok(None);
            };
            let Some(body) = module.body_content_hash(BodyOwner::Const(item.id)) else {
                return Ok(None);
            };
            if workspace.cache.limits().constant_owners == 0 && !seen.insert(id) {
                return Ok(None);
            }
            hash.definition(id);
            hash.digest(&body);
        }
        Ok(Some(workspace.constant_key(
            self.source().module_identity(),
            hash.finish_digest(),
            limits,
        )))
    }
}

impl SignatureFacts {
    /// Prepares the union of local and visible owners once per request. Provider-only
    /// hits need neither their resolver nor a materialized constant body table.
    pub(in crate::db) fn body_environments<'a>(
        &self,
        selected: &HashSet<FileId>,
        const_limits: ConstLimits,
        supplied: impl Fn(FileId) -> Option<&'a ModuleFacts>,
        cancel: &CancellationToken,
    ) -> Result<HashMap<FileId, BodyEnvironment<'_>>, AnalysisError> {
        cancel.check()?;
        let _stage = observe::span("sema.environments");
        let mut owners = HashSet::default();
        let mut dependencies = HashMap::default();
        let mut batch_functions = 0usize;
        // Both the namespace catalog and signed-file index use the project graph's
        // exact lowering addresses. Project contracts from those checked targets.
        for id in selected {
            cancel.check()?;
            let file = &self.files[id];
            if self
                .cache
                .as_ref()
                .and_then(|c| c.session.as_ref())
                .is_some_and(|session| session.contains(file.source().module_identity().package()))
            {
                for function in &file.lowered.module.headers.functions {
                    cancel.check()?;
                    if persistent::eligible(function) {
                        batch_functions = batch_functions.saturating_add(1);
                    }
                }
            }
            let aggregates = self
                .aggregates
                .for_module(file.source().module_identity(), cancel)?;
            let catalog = aggregates.scope(cancel)?;
            let names = &file.names.facts;
            let functions =
                ImportedFunctions::bindings(&self.files, names.imports.foreign_sources(), cancel)?;
            let statics =
                ImportedStatics::bindings(&self.files, names.imports.foreign_sources(), cancel)?;
            let constants = file.accessible_constants(&catalog, cancel)?;
            let required: HashSet<_> = constants
                .iter()
                .map(|source| source.unit.file)
                .chain([*id])
                .collect();
            observe::count("sema.constant_edges", required.len());
            owners.extend(required.iter().copied());
            dependencies.insert(
                *id,
                BodyDependencies {
                    aggregates,
                    functions,
                    statics,
                    constants,
                    required,
                },
            );
        }
        let mut owner_keys = HashMap::default();
        let mut checked = HashMap::default();
        let mut result = HashMap::default();
        let mut owners = owners.into_iter().collect::<Vec<_>>();
        owners.sort_unstable();
        observe::count("sema.constant_owners", owners.len());
        let _owners = observe::span("sema.constant_setup");
        for id in &owners {
            cancel.check()?;
            let Some(record) = self.files.get(id) else {
                continue;
            };
            let key = match &self.cache {
                Some(cache)
                    if cache.session.is_some()
                        || cache.cache.limits().constant_owners != 0
                        || cache.cache.limits().bodies != 0 =>
                {
                    record.constant_key(cache, const_limits, cancel)?
                }
                _ => None,
            };
            if !selected.contains(id)
                && let Some(typed) = supplied(*id)
            {
                checked.insert(*id, OwnerConstants::Supplied(typed));
                if let Some(key) = key {
                    owner_keys.insert(*id, key);
                }
                continue;
            }
            let cached = self
                .cache
                .as_ref()
                .zip(key.as_ref())
                .and_then(|(cache, key)| cache.constants(key));
            cancel.check()?;
            if !selected.contains(id)
                && let Some(cached) = &cached
            {
                #[cfg(test)]
                self.cache.as_ref().unwrap().count_const();
                observe::count("sema.constant_owner_hits", 1);
                checked.insert(*id, OwnerConstants::Pure(cached.clone()));
                owner_keys.insert(*id, key.expect("cached owner key"));
                continue;
            }
            let (aggregates, imported_functions, imported_statics) = match dependencies.get_mut(id)
            {
                Some(imports) => (
                    imports.aggregates.clone(),
                    mem::take(&mut imports.functions),
                    mem::take(&mut imports.statics),
                ),
                None => {
                    let names = &record.names.facts;
                    (
                        self.aggregates
                            .for_module(record.source().module_identity(), cancel)?,
                        ImportedFunctions::bindings(
                            &self.files,
                            names.imports.foreign_sources(),
                            cancel,
                        )?,
                        ImportedStatics::bindings(
                            &self.files,
                            names.imports.foreign_sources(),
                            cancel,
                        )?,
                    )
                }
            };
            let catalog = aggregates.scope(cancel)?;
            if record.retained.is_none()
                && record.lowered.module.headers.consts.is_empty()
                && dependencies
                    .get(id)
                    .is_some_and(|deps| deps.constants.is_empty())
                && self.cache.as_ref().is_some_and(|cache| {
                    cache.session.is_none() && cache.cache.limits().bodies != 0
                })
            {
                catalog.reads.replace(Some(CandidateReads::default()));
            }
            let signatures = match &record.retained {
                Some(signatures) => Arc::clone(signatures),
                None => prepare_body_signatures(
                    record.signatures.facts(),
                    &record.declarations,
                    &catalog,
                    cancel,
                )?,
            };
            let resolver =
                BodyResolver::constants(&record.lowered.module, &record.names.facts, cancel)?;
            let mut environment = BodyEnvironment {
                resolver,
                signatures,
                imported_functions,
                imported_statics,
                aggregates: aggregates.clone(),
                imported_constants: Default::default(),
                constants: None,
                body_reuse: None,
                reads: None,
            };
            let restored = match cached {
                Some(cached) => cached.materialize(record, cancel)?,
                None => None,
            };
            let constants = if let Some(restored) = restored {
                #[cfg(test)]
                self.cache.as_ref().unwrap().count_const();
                observe::count("sema.constant_owner_hits", 1);
                owner_keys.insert(*id, key.expect("restored owner key"));
                restored
            } else {
                let constants =
                    environment.check_constants(record, &catalog, const_limits, cancel)?;
                if let Some((cache, key)) = self.cache.as_ref().zip(key) {
                    if cache.cache.limits().constant_owners == 0 {
                        owner_keys.insert(*id, key);
                    } else if let Some(pure) = PureConstants::detach(record, &constants, cancel)? {
                        cache.publish_constants(key, Arc::new(pure), cancel)?;
                        owner_keys.insert(*id, key);
                    }
                }
                constants
            };
            cancel.check()?;
            let constants = Arc::new(constants);
            checked.insert(*id, OwnerConstants::Current(constants.clone()));
            if selected.contains(id) {
                environment.reads = catalog.reads.take();
                environment.constants = Some(constants);
                result.insert(*id, environment);
            }
        }
        drop(_owners);
        for (id, environment) in &mut result {
            let imports = dependencies
                .remove(id)
                .expect("selected module dependencies");
            environment.imported_constants =
                ImportedConstants::bindings(&self.files, &checked, &imports.constants, cancel)?;
            // A nested function can capture an enclosing binding. Its own
            // direct reads cannot certify that binding across contract edits.
            if let Some(cache) = &self.cache
                && (cache.revised.is_empty()
                    || !self.files[id]
                        .lowered
                        .module
                        .headers
                        .functions
                        .iter()
                        .any(|f| matches!(f.kind, FunctionKind::Local { .. })))
                && let Some(mut keys) = imports
                    .required
                    .iter()
                    .map(|owner| owner_keys.get(owner).copied())
                    .collect::<Option<Vec<_>>>()
            {
                keys.sort_unstable();
                environment.body_reuse =
                    Some(BodyReuse::new(cache, &keys, const_limits, batch_functions));
            }
        }
        cancel.check()?;
        Ok(result)
    }
}

struct BodyDependencies {
    aggregates: AggregateCatalog,
    functions: ImportedFunctions,
    statics: ImportedStatics,
    constants: HashSet<SourceDeclRef>,
    required: HashSet<FileId>,
}

/// Semantic dependencies required to check one file's bodies, bound to this snapshot.
pub(in crate::db) struct BodyEnvironment<'a> {
    pub resolver: BodyResolver<'a>,
    pub signatures: Arc<BodySignatures>,
    pub imported_functions: ImportedFunctions,
    pub imported_statics: ImportedStatics,
    pub imported_constants: ImportedConstants,
    pub constants: Option<Arc<CheckedConstants>>,
    pub aggregates: AggregateCatalog,
    pub body_reuse: Option<BodyReuse<'a>>,
    pub reads: Option<CandidateReads>,
}

impl BodyEnvironment<'_> {
    fn check_constants(
        &self,
        record: &SignedModule,
        catalog: &CatalogView<'_>,
        const_limits: ConstLimits,
        cancel: &CancellationToken,
    ) -> Result<CheckedConstants, Cancelled> {
        // Lexical handles suffice for checking. Navigation is assembled at the
        // final body/module boundary from the current resolver and declarations.
        let _stage = observe::span("sema.constants");
        observe::count(
            "sema.const_decls",
            record.lowered.module.headers.consts.len(),
        );
        let constants = check_bodies_controlled(
            &record.lowered,
            self.resolver.constant_names(),
            &record.declarations,
            BodyInputs {
                prior: None,
                const_limits,
                selection: BodySelection::Constants,
                signatures: &record.signatures,
                body_signatures: &self.signatures,
                imported_functions: &self.imported_functions,
                imported_statics: &self.imported_statics,
                imported_constants: &self.imported_constants,
                constants: None,
                aggregates: catalog,
                body_reuse: None,
            },
            cancel,
        )?;
        Ok(CheckedConstants {
            types: constants.facts.consts,
            values: constants.facts.const_values,
            table: constants.facts.type_table,
            diagnostics: constants.diagnostics,
        })
    }
}
