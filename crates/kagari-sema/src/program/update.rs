//! Source publication compares declarations before projecting body facts into a
//! fresh lowering. The installed analysis survives editing memo eviction.
mod declarations;
mod exports;
mod implementations;
#[cfg(test)]
mod tests;

use self::declarations::Lookups;
use super::{
    CheckedProgram, ProgramCheckError,
    exports::{ExportNamespace, TypeExport},
    preparation_error,
};
use crate::{
    CheckedAnalysis,
    db::{ProjectView, semantic_cache::Fingerprint, signatures::SignedModule},
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    typeck::table::BodyCheckResult,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    observe,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        ids::{BodyOwner, HirOwner, StaticId},
        item::function::{Function, FunctionKind},
    },
    imports::scope::NameTable,
    lower::LoweredModule,
};
use kagari_source::identity::FileId;
use kagari_syntax::lexer::lex;
use kagari_types::visibility::Visibility;
use std::{collections::BTreeMap, ptr, result, sync::Arc};

/// Canonical owner selections. No executable or access authority is conferred.
#[derive(Debug, Default)]
pub struct SourceChanges {
    /// New declarations, replaced bodies and consumers of changed lookups.
    pub changed: HashSet<DefinitionId>,
    /// Targets of new executable paths, including aliases of installed declarations.
    pub new_exports: HashSet<DefinitionId>,
    /// New bindings for executable projection, excluding source-only constructors.
    pub export_paths: BTreeMap<ModuleIdentity, Arc<ExportNamespace>>,
}

pub(crate) struct UpdatePlan<'a> {
    baseline: &'a CheckedProgram,
    prior: HashMap<FileId, &'a CheckedAnalysis>,
    affected: HashSet<ModuleIdentity>,
    changes: SourceChanges,
    // Conservative reachability for member and constant users. Package
    // membership alone does not imply a changed local scope.
    headers: Option<HashSet<FileId>>,
}

#[derive(Clone, Copy)]
pub(crate) struct PriorBodies<'a> {
    old: &'a CheckedAnalysis,
    same_inputs: bool,
    changed: &'a HashSet<DefinitionId>,
}

pub(crate) struct RetainedBody {
    pub(crate) hash: Fingerprint,
    pub(crate) facts: Arc<BodyCheckResult>,
}

// In a checked module free functions have unique names. A matching
// slot, kind and spelling therefore identify the same declaration.
// Reordering or insertion can move slots. Methods and locals additionally
// depend on their parent. Use the canonical map in all those cases.
fn aligned_free(old: &CheckedAnalysis, current: &Function) -> bool {
    current.kind == FunctionKind::User
        && old
            .lowered
            .module
            .headers
            .functions
            .get(current.id.index())
            .is_some_and(|previous| {
                previous.kind == FunctionKind::User && previous.name == current.name
            })
}

impl<'a> PriorBodies<'a> {
    pub(crate) fn unchanged(self, new: &SignedModule) -> Option<&'a CheckedAnalysis> {
        (self.same_inputs && Arc::ptr_eq(&self.old.lowered, &new.lowered)).then_some(self.old)
    }

    pub(crate) fn function(
        self,
        function: &Function,
        declarations: &Declarations,
    ) -> Option<RetainedBody> {
        let id = function.id;
        let key = declarations.definition(ResolvedName::Function(id))?;
        if self.changed.contains(key) {
            return None;
        }
        let previous = if aligned_free(self.old, function) {
            id
        } else if let ResolvedName::Function(previous) =
            self.old.declarations.definition_target(key)?
        {
            previous
        } else {
            return None;
        };
        let owner = BodyOwner::Function(previous);
        let hash = self.old.typed.body_hashes.get(&owner).copied().flatten()?;
        let facts = self.old.typed.type_table().detached_body(owner)?;
        (facts.is_valid() && facts.diagnostics().is_empty()).then_some(RetainedBody { hash, facts })
    }
}

type Result<T> = result::Result<T, ProgramCheckError>;

fn check(cancel: &CancellationToken) -> Result<()> {
    cancel.check().map_err(|_| ProgramCheckError::Cancelled)
}

fn reject(message: impl Into<String>) -> ProgramCheckError {
    ProgramCheckError::Update(message.into())
}

impl CheckedProgram {
    pub(crate) fn member(&self, identity: &ModuleIdentity) -> Option<&CheckedAnalysis> {
        let unit = self.root().names.catalog.source_unit(identity)?;
        self.modules.get(*self.by_file.get(&unit.file)?)
    }

    pub(crate) fn signature_workspace(&self) -> Option<Fingerprint> {
        self.workspace
    }

    /// The caller proved the type environment. Local slots and spans
    /// additionally require the exact arena.
    pub(crate) fn signature_owner(&self, lowered: &Arc<LoweredModule>) -> Option<&CheckedAnalysis> {
        let old = self.member(lowered.source.module_identity())?;
        (Arc::ptr_eq(&old.lowered, lowered) && old.signatures.diagnostics().is_empty())
            .then_some(old)
    }
}

impl<'a> UpdatePlan<'a> {
    pub(super) fn prepare(
        baseline: &'a CheckedProgram,
        snapshot: &ProjectView,
        order: &[ModuleIdentity],
        inherited: bool,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let signatures = snapshot
            .update_signatures(baseline, cancel)
            .map_err(preparation_error)?;
        let mut plan = Self {
            baseline,
            prior: HashMap::default(),
            affected: HashSet::default(),
            changes: SourceChanges::default(),
            headers: None,
        };
        // Preserve ordinary syntax and signature diagnostics for erroneous inputs.
        if !signatures.shared_valid {
            return Ok(plan);
        }
        if (!inherited && order.len() != baseline.modules.len())
            || baseline.const_limits != snapshot.inputs().const_limits()
        {
            return Err(reject(
                "source update changes the module closure or analysis limits",
            ));
        }
        let mut lookups = Lookups::default();
        for identity in order {
            check(cancel)?;
            let old = baseline.member(identity).ok_or_else(|| {
                reject(format!(
                    "new module {identity} requires a fresh installation"
                ))
            })?;
            if inherited {
                plan.prior.insert(old.lowered.source.id(), old);
                continue;
            }
            let node = snapshot
                .module_graph()
                .node(identity)
                .expect("reachable module");
            // A new self-reexport may introduce a reflexive edge. It cannot
            // expand the module's scope or change the installed topology.
            if !baseline
                .dependencies(identity)
                .expect("installed module")
                .iter()
                .filter(|id| *id != identity)
                .eq(node.dependencies().iter().filter(|id| *id != identity))
            {
                return Err(reject(format!(
                    "source update changes dependencies of {identity}"
                )));
            }
            plan.prior.insert(node.file, old);
        }
        if baseline.workspace.is_none() || baseline.workspace != signatures.workspace() {
            plan.headers = Some(plan.header_changes(snapshot, cancel)?);
        }
        for (&file, &old) in &plan.prior {
            check(cancel)?;
            if plan
                .headers
                .as_ref()
                .is_none_or(|files| files.contains(&file))
            {
                lookups.compare(
                    old,
                    &signatures.files[&file],
                    &signatures.aggregates,
                    plan.headers.is_none(),
                    &mut plan.changes,
                    cancel,
                )?;
            }
        }
        lookups.validate()?;
        if let Some(headers) = &plan.headers {
            for (&file, &old) in &plan.prior {
                check(cancel)?;
                if !headers.contains(&file) {
                    continue;
                }
                lookups.affected_bindings(
                    old,
                    &signatures.files[&file],
                    &mut plan.changes.changed,
                    cancel,
                )?;
            }
        }
        let visible = plan.prior.iter().filter_map(|(file, &old)| {
            plan.headers
                .as_ref()
                .is_none_or(|files| files.contains(file))
                .then_some(old)
        });
        lookups.affect_users(visible, &mut plan.changes.changed, cancel)?;
        for (&file, &old) in &plan.prior {
            check(cancel)?;
            let new = &signatures.files[&file];
            if !Arc::ptr_eq(&old.lowered, &new.lowered) {
                select_bodies(old, new, &mut plan.changes.changed, cancel)?;
            }
        }
        for id in &plan.changes.changed {
            check(cancel)?;
            plan.affected.insert(id.module().clone());
        }
        Ok(plan)
    }

    fn header_changes(
        &self,
        snapshot: &ProjectView,
        cancel: &CancellationToken,
    ) -> Result<HashSet<FileId>> {
        let graph = snapshot.module_graph();
        if !self
            .baseline
            .root()
            .names
            .catalog
            .same_packages(&graph.catalog)
        {
            return Ok(self.prior.keys().copied().collect());
        }
        let mut pending = Vec::new();
        for (&file, &old) in &self.prior {
            check(cancel)?;
            let current = snapshot.module(file).expect("checked module");
            if !ptr::eq(current.lowered(), old.lowered.as_ref()) {
                pending.push(file);
            }
        }
        let mut affected = HashSet::default();
        while let Some(file) = pending.pop() {
            check(cancel)?;
            if !affected.insert(file) {
                continue;
            }
            let owner = self.prior[&file].lowered.source.module_identity();
            let Some(users) = graph.dependents(owner) else {
                return Ok(self.prior.keys().copied().collect());
            };
            for user in users {
                check(cancel)?;
                if self.prior.contains_key(user) {
                    pending.push(*user);
                }
            }
        }
        observe::count("sema.header_readers", affected.len());
        Ok(affected)
    }

    pub(super) fn shared_namespace(
        &self,
        owner: &ModuleIdentity,
        file: FileId,
        names: &NameTable,
    ) -> Option<&Arc<ExportNamespace>> {
        let previous = self.baseline.exports().namespaces().get(owner)?;
        if self.headers.as_ref()?.contains(&file) {
            let old = self.prior.get(&file)?;
            // Public targets come from these candidates. A closed alias
            // additionally depends on normalization in its defining module.
            if !ptr::eq(old.names.items.as_ref(), names)
                || previous
                    .types
                    .values()
                    .any(|ty| matches!(ty, TypeExport::Closed(_)))
            {
                return None;
            }
        }
        Some(previous)
    }

    pub(super) fn reuses_implementations(&self, file: FileId, module: &CheckedAnalysis) -> bool {
        self.prior(file).is_some_and(|prior| {
            prior.same_inputs && Arc::ptr_eq(&prior.old.lowered, &module.lowered)
        })
    }

    pub(crate) fn prior(&self, file: FileId) -> Option<PriorBodies<'_>> {
        let old = *self.prior.get(&file)?;
        Some(PriorBodies {
            old,
            same_inputs: !self.affected.contains(old.lowered.source.module_identity()),
            changed: &self.changes.changed,
        })
    }

    pub(super) fn finish(
        mut self,
        program: &CheckedProgram,
        order: &[ModuleIdentity],
        cancel: &CancellationToken,
    ) -> Result<SourceChanges> {
        if self.prior.len() != order.len() {
            return Err(reject("incomplete source declaration comparison"));
        }
        if self.baseline.root().lowered.source.module_identity()
            != program.root().lowered.source.module_identity()
        {
            return Err(reject("changed source root"));
        }
        if self.headers.is_some() {
            exports::compare(self.baseline, program, &mut self.changes, cancel)?;
        }
        for identity in order {
            check(cancel)?;
            let new = program.member(identity).expect("checked selection");
            let old = self.prior[&new.lowered.source.id()];
            if !self.affected.contains(old.lowered.source.module_identity())
                && Arc::ptr_eq(&old.lowered, &new.lowered)
            {
                continue;
            }
            for item in &new.lowered.module.headers.consts {
                check(cancel)?;
                let key = new
                    .declarations
                    .definition(ResolvedName::Const(item.id))
                    .expect("checked constant");
                if let Some(ResolvedName::Const(prev)) = old.declarations.definition_target(key)
                    && (old.typed.const_values().get(&prev)
                        != new.typed.const_values().get(&item.id)
                        || old.typed.consts().get(&prev) != new.typed.consts().get(&item.id))
                {
                    // Compact publishes public declarations even when the module
                    // currently has no public path from the root.
                    if item.visibility == Visibility::Public || item.owner.is_some() {
                        return Err(reject(format!("changed constant contract: {key:?}")));
                    }
                    self.changes.changed.insert(key.clone());
                }
            }
            for item in &new.lowered.module.headers.statics {
                check(cancel)?;
                let key = new
                    .declarations
                    .definition(ResolvedName::Static(item.id))
                    .expect("checked static");
                if let Some(ResolvedName::Static(prev)) = old.declarations.definition_target(key) {
                    let before = BodyOwner::Static(prev);
                    let after = BodyOwner::Static(item.id);
                    if new.typed.body(after) != old.typed.body(before)
                        || !new.names.same_bindings(after, &old.names, before)
                    {
                        self.changes.changed.insert(key.clone());
                    }
                }
            }
        }
        check(cancel)?;
        Ok(self.changes)
    }
}

fn select_bodies(
    old: &CheckedAnalysis,
    new: &SignedModule,
    changed: &mut HashSet<DefinitionId>,
    cancel: &CancellationToken,
) -> Result<()> {
    let module = &new.lowered.module;
    for function in &module.headers.functions {
        check(cancel)?;
        let id = function.id;
        let Some(body) = module.function_body(id) else {
            continue;
        };
        let key = || {
            new.declarations
                .definition(ResolvedName::Function(id))
                .expect("signed function")
        };
        let previous = if aligned_free(old, function) {
            id
        } else if let Some(ResolvedName::Function(previous)) =
            old.declarations.definition_target(key())
        {
            previous
        } else {
            continue;
        };
        let enclosing_changed = if let FunctionKind::Local { block } = function.kind {
            match block.owner() {
                HirOwner::Body(BodyOwner::Function(parent)) => {
                    let owner = new
                        .declarations
                        .definition(ResolvedName::Function(parent))
                        .expect("lexical parent");
                    changed.contains(owner)
                }
                _ => true,
            }
        } else if old
            .lowered
            .module
            .function_body(previous)
            .is_some_and(|before| {
                let a = old.lowered.module.block_span(before);
                let b = module.block_span(body);
                old.lowered.source.text()[a.start..a.end] == new.source().text()[b.start..b.end]
            })
        {
            // Both blocks parsed without recovery under the same declaration.
            // Byte equality includes all local declarations. Edited trivia still
            // falls through to the structural comparison.
            false
        } else {
            old.typed
                .body_hashes
                .get(&BodyOwner::Function(previous))
                .copied()
                .flatten()
                != module.body_content_hash(BodyOwner::Function(id))
        };
        if enclosing_changed {
            changed.insert(key().clone());
        }
    }
    for item in &module.headers.statics {
        check(cancel)?;
        let id = item.id;
        let key = new
            .declarations
            .definition(ResolvedName::Static(id))
            .expect("signed static");
        if let Some(ResolvedName::Static(previous)) = old.declarations.definition_target(key)
            && !same_initializer(old, previous, new, id)
        {
            changed.insert(key.clone());
        }
    }
    Ok(())
}

fn same_initializer(
    old: &CheckedAnalysis,
    previous: StaticId,
    new: &SignedModule,
    current: StaticId,
) -> bool {
    let Some(before) = old.lowered.module.static_initializer_span(previous) else {
        return false;
    };
    let Some(after) = new.lowered.module.static_initializer_span(current) else {
        return false;
    };
    let a = &old.lowered.source.text()[before.start..before.end];
    let b = &new.source().text()[after.start..after.end];
    a == b
        || lex(a)
            .iter()
            .filter(|t| !t.kind.is_trivia())
            .map(|t| &a[t.span.start..t.span.end])
            .eq(lex(b)
                .iter()
                .filter(|t| !t.kind.is_trivia())
                .map(|t| &b[t.span.start..t.span.end]))
}
