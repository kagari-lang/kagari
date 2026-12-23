//! A source edit roots each installed application of the edited declaration.
//! Ordinary references to other installed applications remain symbolic.

use crate::{
    bytecode::symbols::Symbols,
    source::{
        admission::CheckedModule,
        lower::{
            MirLoweringError, ModuleLowering, ModuleLoweringInputs, abi::named,
            instances::InstancePlanner,
        },
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_bytecode::patch::Contracts;
use kagari_exec::exec_types::{ConcreteFunctionIdentity, PublicItem, named::NamedContract};
use kagari_hir::hir::item::function::FunctionKind;
use kagari_sema::{
    program::update::SourceChanges, resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
};
use kagari_types::visibility::Visibility;
use rpds::HashTrieMapSync;
use std::collections::{BTreeSet, HashMap};

pub(super) struct Applications<'a> {
    base: &'a Contracts,
    symbols: &'a HashTrieMapSync<ModuleIdentity, Symbols>,
    aliases: HashMap<&'a ModuleIdentity, Vec<&'a DefinitionId>>,
    roots: HashMap<ModuleIdentity, Vec<DefinitionId>>,
}

impl<'a> ModuleLoweringInputs<'a> {
    pub(in crate::source) fn select(
        &mut self,
        base: &'a Contracts,
        changes: &'a SourceChanges,
        mut activate: impl FnMut(&ModuleIdentity),
        cancel: &CancellationToken,
    ) -> Result<(), MirLoweringError> {
        let symbols = self
            .compilation
            .implementation_symbols()
            .ok_or(MirLoweringError::MissingBinding("source update admission"))?;
        let mut roots = HashMap::new();
        let mut defaults = HashMap::new();
        let mut aliases = HashMap::new();
        for declaration in &changes.new_exports {
            cancel.check()?;
            aliases
                .entry(declaration.module())
                .or_insert_with(Vec::new)
                .push(declaration);
        }
        for declarations in aliases.values_mut() {
            declarations.sort_unstable();
        }
        for declaration in &changes.changed {
            cancel.check()?;
            if declaration.kind() == Some(DefinitionKind::Method)
                && let Some(owner) = declaration.parent()
                && owner.kind() == Some(DefinitionKind::Trait)
            {
                defaults
                    .entry(owner)
                    .or_insert_with(Vec::new)
                    .push(declaration);
            }
            roots
                .entry(declaration.module().clone())
                .or_insert_with(Vec::new)
                .push(declaration.clone());
        }
        // An inherited body is installed by the implementing module, which
        // may be outside the edited trait's source dependency closure.
        for (trait_id, methods) in defaults {
            for implementation in self
                .catalog
                .declared_trait_implementations(trait_id, cancel)
            {
                let implementation = implementation?;
                for method in &methods {
                    cancel.check()?;
                    if !implementation.methods.contains_key(*method)
                        && let Some(placement) = self
                            .catalog
                            .implementation_method_target(implementation, method)
                    {
                        let owner = implementation.id.module();
                        activate(owner);
                        roots
                            .entry(owner.clone())
                            .or_default()
                            .push(placement.clone());
                    }
                }
            }
        }
        for items in roots.values_mut() {
            items.sort_unstable();
        }
        self.changes = Some(Applications {
            base,
            symbols,
            aliases,
            roots,
        });
        Ok(())
    }

    pub(in crate::source) fn installed(
        &self,
        id: &ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<bool, MirLoweringError> {
        match &self.changes {
            Some(changes) => changes.installed(id, cancel),
            None => Ok(false),
        }
    }
}

impl Applications<'_> {
    pub(super) fn roots(&self, owner: &ModuleIdentity) -> &[DefinitionId] {
        self.roots.get(owner).map_or(&[], Vec::as_slice)
    }

    pub(super) fn installed(
        &self,
        id: &ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<bool, MirLoweringError> {
        if let Some(symbols) = self.symbols.get(id.module()) {
            return Ok(self.base.slot(&symbols.function(id, cancel)?).is_some());
        }
        Ok(self.base.slot(id).is_some())
    }

    pub(super) fn seed(
        &self,
        module: &CheckedModule<'_>,
        planner: &mut InstancePlanner<'_>,
    ) -> Result<(), MirLoweringError> {
        let owner = module.source().module_identity();
        // A complete checked input also carries unchanged initializers.
        // Only a static root can introduce a new cell into a delta.
        if self
            .roots(owner)
            .iter()
            .any(|id| id.kind() == Some(DefinitionKind::Static))
        {
            planner.enqueue_statics()?;
        }
        for &declaration in self.aliases.get(owner).into_iter().flatten() {
            planner.check()?;
            if declaration.kind() == Some(DefinitionKind::Static) {
                planner.static_slot(declaration.clone())?;
            }
        }
        for declaration in self.roots(owner) {
            planner.check()?;
            if declaration.kind() == Some(DefinitionKind::Impl)
                && let Some(implementation) =
                    planner.module_catalog.implementation_signature(declaration)
                && implementation.generic_params.is_empty()
            {
                planner.record_interface(declaration, &[], Span::default())?;
                continue;
            }
            let Some(ResolvedName::Function(id)) = module
                .environment()
                .declarations()
                .definition_target(declaration)
            else {
                if let Some(derived) = module.derived_method(declaration) {
                    self.retain(declaration, planner, derived.request.site)?;
                } else if planner.module_catalog.default_method(declaration).is_some() {
                    self.retain(declaration, planner, Span::default())?;
                }
                continue;
            };
            let function = &module.headers().functions[id.index()];
            let typed = module
                .environment()
                .signatures()
                .function(id)
                .ok_or(MirLoweringError::MissingTypedFunction(id))?;
            if typed.implementation != FunctionImplementation::Script
                || matches!(function.kind, FunctionKind::TraitMethod(_))
            {
                continue;
            }
            if typed.generic_params.is_empty()
                && !matches!(function.kind, FunctionKind::Local { .. })
            {
                planner.enqueue(id, Vec::new(), Span::default())?;
            } else {
                self.retain(declaration, planner, Span::default())?;
            }
        }
        Ok(())
    }

    fn retain(
        &self,
        declaration: &DefinitionId,
        planner: &mut InstancePlanner<'_>,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let key = match self.symbols.get(declaration.module()) {
            Some(symbols) => symbols.definition(declaration)?,
            None => declaration.clone(),
        };
        let mut applications = Vec::new();
        for old in self.base.applications(&key) {
            planner.check()?;
            applications.push(&old.arguments);
        }
        applications.sort_unstable();
        for arguments in applications {
            planner.enqueue_declaration(declaration, arguments.clone(), span)?;
        }
        Ok(())
    }

    // Materialized declarations are known after the demand fixed point.
    // Keep the full declaration environment in Sema. The emitter only needs
    // free signatures for emitted applications and newly exposed aliases.
    pub(super) fn complete_abi(
        &self,
        state: &mut ModuleLowering<'_>,
        inputs: &ModuleLoweringInputs<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), MirLoweringError> {
        let module = state.owner;
        let owner = module.source().module_identity();
        let scoped = inputs.scope_module(module, cancel)?;
        let mut seen = BTreeSet::new();
        for declaration in state
            .source_bodies
            .iter()
            .map(|(declaration, _)| declaration)
            .chain(
                state
                    .instances
                    .static_slots
                    .values()
                    .filter_map(|slot| slot.contract.local_owner()),
            )
            .chain(self.aliases.get(owner).into_iter().flatten().copied())
            .chain(self.roots.get(owner).into_iter().flatten())
        {
            cancel.check()?;
            if declaration.module() != owner || !seen.insert(declaration) {
                continue;
            }
            let Some(ResolvedName::Function(id)) = module
                .environment()
                .declarations()
                .definition_target(declaration)
            else {
                continue;
            };
            let function = &module.headers().functions[id.index()];
            if !named::defer(function) {
                continue;
            }
            let named = named::function_record(module, scoped.view(), function)?;
            if function.visibility == Visibility::Public
                && function.kind == FunctionKind::User
                && let NamedContract::Function(record) = &named.contract
            {
                state
                    .abi
                    .public_items
                    .push(PublicItem::Function(record.clone()));
            }
            state.abi.named_declarations.push(named);
        }
        for slot in state.instances.static_slots.values() {
            cancel.check()?;
            if &slot.contract.supplier == owner && slot.contract.visibility == Visibility::Public {
                state
                    .abi
                    .public_items
                    .push(PublicItem::Static(slot.contract.clone()));
            }
        }
        Ok(())
    }
}
