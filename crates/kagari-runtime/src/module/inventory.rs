//! Complete referenced identity inventory, prepared once per immutable product.
use crate::{
    error::{RuntimeError, reason::CancellationReason},
    metadata::TypeId,
    module::{ExecutableModule, VerifiedProgram},
    reload::updates::coverage::CoverageFacts,
};

use kagari_bytecode::{
    module::BytecodeModule, program::ModuleRef, source_package::VerifiedSourcePackage,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_contract::{
    exports::ProgramExports,
    types::{PublicItem, identity::AbiDeclarations},
    updates::UpdateEvidence,
};
use kagari_types::ty::{
    GenericParam,
    binder::{BinderOwner, TupleBinder},
};
use std::{collections::HashSet, sync::Arc};

impl VerifiedProgram {
    /// Names for reload correspondence, not admission. References and source-only
    /// anchors must never populate the lexical declaration set below.
    pub(super) fn prepare_definition_references(
        modules: &[Arc<BytecodeModule>],
        exports: &ProgramExports,
        update_evidence: &UpdateEvidence,
        update_coverage: &CoverageFacts,
        source: Option<&VerifiedSourcePackage>,
        cancel: &CancellationToken,
    ) -> Result<Arc<[DefinitionId]>, RuntimeError> {
        let mut ids = HashSet::new();
        let mut visit = |id: &DefinitionId| {
            ids.insert(id.clone());
            Ok(())
        };
        for module in modules {
            module
                .visit_definition_ids(&mut visit, cancel)
                .map_err(identity_error)?;
        }
        exports
            .visit_definition_ids(&mut visit, cancel)
            .map_err(identity_error)?;
        update_evidence
            .visit_definition_ids(&mut visit, cancel)
            .map_err(identity_error)?;
        update_coverage
            .visit_definition_ids(&mut visit, cancel)
            .map_err(identity_error)?;
        if let Some(source) = source {
            source
                .records()
                .visit_definition_ids(&mut visit, cancel)
                .map_err(identity_error)?;
        }
        cancel
            .check()
            .map_err(|_| identity_error(DefinitionReferenceError::Cancelled))?;
        Ok(ids.into_iter().collect::<Vec<_>>().into())
    }
}

fn identity_error(error: DefinitionReferenceError) -> RuntimeError {
    match error {
        DefinitionReferenceError::Cancelled => {
            RuntimeError::from(CancellationReason::ProgramDeclarationInventoryCancelled)
        }
        error => RuntimeError::module_validation(error.to_string()),
    }
}

#[derive(Debug)]
pub(super) struct LocalDefinitions {
    declarations: HashSet<DefinitionId>,
    tuple_binders: HashSet<TupleBinder>,
    tuple_placements: HashSet<DefinitionId>,
}

impl LocalDefinitions {
    pub(super) fn collect(
        module: &BytecodeModule,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        let mut ids = AbiDeclarations {
            public_items: &module.public_items,
            private_types: &module.private_types,
            named_declarations: &module.named_declarations,
            trait_contracts: &module.trait_contracts,
            native_declarations: &module.native_declarations,
        }
        .collect(&module.identity, cancel)?;
        // Compiler-generated body owners have executable records but no authored
        // ABI declaration. Layout applications and imported statics are not owners.
        ids.extend(module.functions.iter().filter_map(|function| {
            function
                .identity
                .as_ref()
                .map(|identity| identity.declaration.clone())
        }));
        ids.extend(
            module
                .module_slots
                .iter()
                .filter(|slot| slot.contract.supplier == module.identity)
                .map(|slot| slot.contract.declaration.clone()),
        );
        // Only binder declarations in verified tables or bodies admit tuple slots;
        // references to a tuple binder elsewhere do not make it available.
        let table_parameters = module.public_items.iter().filter_map(|item| match item {
            PublicItem::InterfaceTable(table) => Some((&table.declaration, &table.generic_params)),
            _ => None,
        });
        let body_parameters = module.functions.iter().filter_map(|function| {
            Some((
                &function.identity.as_ref()?.declaration,
                &function.metadata.semantic.generic.as_ref()?.parameters,
            ))
        });
        let mut tuple_binders = HashSet::new();
        let mut tuple_placements = HashSet::new();
        for (placement, parameters) in table_parameters.chain(body_parameters) {
            cancel
                .check()
                .map_err(|_| DefinitionReferenceError::Cancelled)?;
            let Some(BinderOwner::Tuple(binder)) = parameters.first().map(|param| &param.owner)
            else {
                continue;
            };
            // Verified tuple declarations carry one exact owner and ordered slots.
            if binder.module == module.identity {
                tuple_placements.insert(placement.clone());
                tuple_binders.insert(binder.as_ref().clone());
            }
        }
        Ok(Self {
            declarations: ids,
            tuple_binders,
            tuple_placements,
        })
    }
}

/// Resolve literal type names in one exact member's verified dependency closure.
/// Linked external types contribute only after the registry matched their records.
pub(crate) struct LexicalDefinitions<'a> {
    owner: &'a ExecutableModule,
    dependencies: Option<Vec<ModuleRef>>,
}

impl<'a> LexicalDefinitions<'a> {
    pub(crate) fn new(owner: &'a ExecutableModule) -> Self {
        Self {
            owner,
            dependencies: None,
        }
    }

    pub(crate) fn contains(&mut self, id: &DefinitionId) -> bool {
        if id.kind() == Some(DefinitionKind::HostType) {
            return self.host_type(id).is_some();
        }
        self.any_local(|member| member.declarations.contains(id))
    }

    pub(crate) fn contains_parameter(&mut self, parameter: &GenericParam) -> bool {
        match &parameter.owner {
            BinderOwner::Authored(id) if id.kind() == Some(DefinitionKind::HostType) => {
                self.contains(id)
            }
            // An executable placement is still a reference target, but it is not
            // an authored alias for the tuple binder declared by that record.
            BinderOwner::Authored(id) => self.any_local(|member| {
                member.declarations.contains(id) && !member.tuple_placements.contains(id)
            }),
            BinderOwner::Tuple(binder) => self.any_local(|member| {
                parameter.position < binder.arity as usize
                    && member.tuple_binders.contains(binder.as_ref())
            }),
        }
    }

    fn any_local(&mut self, mut matches: impl FnMut(&LocalDefinitions) -> bool) -> bool {
        let definitions = &self.owner.program.code.local_definitions;
        matches(&definitions[self.owner.slot().index()])
            || self
                .dependencies()
                .iter()
                .any(|slot| matches(&definitions[slot.index()]))
    }

    /// A Host declaration name alone cannot stand in for a linked external slot.
    /// Verified executable signatures carry local requirements; runtime-created
    /// type arguments can also use slots linked by a reachable member of their
    /// supplying generation.
    pub(crate) fn host_type(&mut self, id: &DefinitionId) -> Option<TypeId> {
        let owner = self.owner;
        owner.host_type(id).or_else(|| {
            self.dependencies().iter().find_map(|slot| {
                owner.program.modules[slot.index()]
                    .host_types
                    .get(id)
                    .copied()
            })
        })
    }

    fn dependencies(&mut self) -> &[ModuleRef] {
        let owner = self.owner;
        self.dependencies.get_or_insert_with(|| {
            let program = owner.verified_program();
            let mut seen = HashSet::from([owner.slot()]);
            let mut pending = owner.bytecode.dependencies.clone();
            let mut dependencies = Vec::new();
            while let Some(slot) = pending.pop() {
                if seen.insert(slot) {
                    dependencies.push(slot);
                    pending.extend_from_slice(&program.modules[slot.index()].dependencies);
                }
            }
            dependencies
        })
    }
}
