use crate::instruction::ConstructionTarget;
use crate::{
    artifact::{ArtifactFingerprint, DependencyFingerprint},
    instruction::{BytecodeInstruction, CallTarget},
    module::BytecodeModule,
    program::verified::ProgramVerification,
    suspension::FlowBudget,
    trait_bounds::{self, preparation::VerificationResources},
    verifier,
    verifier::BytecodeVerificationError,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, references::DefinitionReferenceError, wire::MAX_PORTABLE_IDENTITY_RECORDS,
    },
};
use kagari_contract::{
    exports::ProgramExports,
    host::external::bindings_match as external_bindings_match,
    layout, types as abi,
    types::{
        InterfaceBridge, PublicItem, materialization, named::correspondence::validate_inventory,
        verify,
    },
    updates::{UpdateEvidence, limits::UpdateError},
};
use kagari_types::{declaration::TypeDefKind, language::Protocol, ty::Ty};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    slice,
};

mod construction;
pub mod exports;
pub(crate) mod identity;
pub mod updates;
pub mod verified;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModuleRef(u32);

impl ModuleRef {
    pub fn new(index: usize) -> Self {
        Self(index as u32)
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Editable executable dependency records with portable declaration identities.
/// Module and function slots are program-local; module references may form cycles.
/// Verification produces separately owned immutable evidence.
#[derive(Debug, Clone)]
pub struct BytecodeProgram {
    pub root: ModuleRef,
    pub modules: Vec<BytecodeModule>,
    pub exports: ProgramExports,
    pub update_evidence: UpdateEvidence,
}

/// Check a complete graph, including each module’s exact declaration and dependency scope.
pub fn verify_program(
    program: &BytecodeProgram,
    cancel: &CancellationToken,
) -> Result<(), BytecodeVerificationError> {
    verify_graph(program, cancel).map(|_| ())
}

pub(crate) fn verify_graph(
    program: &BytecodeProgram,
    cancel: &CancellationToken,
) -> Result<ProgramVerification, BytecodeVerificationError> {
    let result = verify_graph_inner(program, MAX_PORTABLE_IDENTITY_RECORDS, cancel);
    cancel
        .check()
        .map_err(|_| BytecodeVerificationError::Cancelled)?;
    result
}

fn verify_graph_inner(
    program: &BytecodeProgram,
    mut declaration_budget: usize,
    cancel: &CancellationToken,
) -> Result<ProgramVerification, BytecodeVerificationError> {
    cancel
        .check()
        .map_err(|_| BytecodeVerificationError::Cancelled)?;
    let mut flow_budget = FlowBudget::new(cancel);
    let mut suspensions = Vec::with_capacity(program.modules.len());
    let invalid = || BytecodeVerificationError::InvalidProgramGraph;
    if program.modules.len() > u32::MAX as usize || program.root.index() >= program.modules.len() {
        return Err(invalid());
    }
    for module in &program.modules {
        let mut dependencies = HashSet::new();
        if module.dependencies.iter().any(|dependency| {
            dependency.index() >= program.modules.len() || !dependencies.insert(*dependency)
        }) {
            return Err(invalid());
        }
    }
    let mut identities = HashSet::new();
    let mut declarations = Vec::with_capacity(program.modules.len());
    for module in &program.modules {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        if !identities.insert(&module.identity) {
            return Err(invalid());
        }
        suspensions.push(verifier::verify_module_with_program(
            module,
            Some(program),
            &mut flow_budget,
        )?);
        declarations.push(identity::collect(module, &mut declaration_budget, cancel)?);
        #[cfg(test)]
        tests::after_module(cancel);
    }
    validate_inventory(
        program
            .modules
            .iter()
            .flat_map(|module| &module.named_declarations),
        cancel,
    )
    .map_err(|error| match error {
        DefinitionReferenceError::Cancelled => BytecodeVerificationError::Cancelled,
        _ => BytecodeVerificationError::InvalidPublicAbi,
    })?;
    let mut resources = VerificationResources::new(program.modules.iter().collect(), cancel)?;
    let mut evidence_scopes = Vec::with_capacity(program.modules.len());
    let mut layouts = HashMap::new();
    let mut enum_layouts = HashMap::new();
    for (index, module) in program.modules.iter().enumerate() {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        for layout in &module.structures {
            if let Some(previous) = layouts.insert((&layout.declaration, &layout.arguments), layout)
                && previous != layout
            {
                return Err(BytecodeVerificationError::InvalidStructLayout);
            }
        }
        for layout in &module.structures {
            let Some(owner) = resources
                .module_indices
                .get(layout.declaration.module())
                .map(|index| &program.modules[*index])
            else {
                continue;
            };
            let Some(template) = owner.public_items.iter().find(|item| {
                matches!(item, PublicItem::Type(ty) if ty.kind == TypeDefKind::Struct && layout.declaration.name() == Some(ty.name.as_str()))
            }) else { continue; };
            if !layout::struct_abi_matches(
                slice::from_ref(layout),
                &owner.identity,
                slice::from_ref(template),
                cancel,
            )
            .map_err(|_| BytecodeVerificationError::Cancelled)?
            {
                return Err(BytecodeVerificationError::InvalidStructLayout);
            }
        }
        for layout in &module.enumerations {
            if let Some(previous) =
                enum_layouts.insert((&layout.declaration, &layout.arguments), layout)
                && previous != layout
            {
                return Err(BytecodeVerificationError::InvalidEnumLayout);
            }
        }

        for layout in &module.enumerations {
            let Some(owner) = resources
                .module_indices
                .get(layout.declaration.module())
                .map(|index| &program.modules[*index])
            else {
                continue;
            };
            let Some(template) = owner.public_items.iter().find(|item| {
                matches!(item, PublicItem::Type(ty) if ty.kind == TypeDefKind::Enum && layout.declaration.name() == Some(ty.name.as_str()))
            }) else { continue; };
            if !layout::enum_abi_matches(
                slice::from_ref(layout),
                &owner.identity,
                slice::from_ref(template),
                cancel,
            )
            .map_err(|_| BytecodeVerificationError::Cancelled)?
            {
                return Err(BytecodeVerificationError::InvalidEnumLayout);
            }
        }
        let mut reachable = HashSet::new();
        let mut pending = module.dependencies.clone();
        while let Some(dependency) = pending.pop() {
            cancel
                .check()
                .map_err(|_| BytecodeVerificationError::Cancelled)?;
            if reachable.insert(dependency) {
                pending.extend_from_slice(&program.modules[dependency.index()].dependencies);
            }
        }
        let mut indices = reachable
            .iter()
            .map(|module| module.index())
            .collect::<Vec<_>>();
        if !reachable.contains(&ModuleRef::new(index)) {
            indices.push(index);
        }
        indices.sort_unstable();
        let visible_modules = indices
            .iter()
            .map(|index| &program.modules[*index])
            .collect::<Vec<_>>();
        let closure = &visible_modules;

        if !external_bindings_match(
            &module.external_types,
            |id| {
                closure
                    .iter()
                    .find_map(|owner| abi::type_contract(&owner.identity, &owner.public_items, &id))
            },
            cancel,
        )
        .map_err(|_| BytecodeVerificationError::InvalidProgramGraph)?
        {
            return Err(BytecodeVerificationError::InvalidHostInterface(
                "external type dependency disagrees with its defining module".into(),
            ));
        }
        if !verify::trait_references_match(
            &module.trait_references,
            |id| {
                closure.iter().find_map(|owner| {
                    abi::trait_contract(
                        &owner.identity,
                        &owner.public_items,
                        &owner.trait_contracts,
                        &id,
                    )
                })
            },
            cancel,
        )
        .map_err(|_| BytecodeVerificationError::InvalidInterfaceTable)?
        {
            return Err(BytecodeVerificationError::InvalidInterfaceTable);
        }
        for item in &module.public_items {
            let PublicItem::InterfaceTable(table) = item else {
                continue;
            };
            let Ty::Trait(instance) = &table.trait_type else {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            };
            let trait_id = &instance.declaration;

            if let Some(kind) = Protocol::from_definition(&instance.declaration)
                && table.bridge != Some(InterfaceBridge::Intrinsic)
                && !kind.host_implementable()
                && matches!(table.for_type, Ty::Host(_))
            {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            }
            if trait_id.module() == &module.identity {
                continue;
            }
            if trait_id.depth() != 1
                || trait_id.kind() != Some(DefinitionKind::Trait)
                || trait_id.occurrence() != Some(0)
            {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            }
            let Some((owner_index, owner)) = resources
                .module_indices
                .get(trait_id.module())
                .map(|index| (*index, &program.modules[*index]))
            else {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            };
            if !reachable.contains(&ModuleRef::new(owner_index)) {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            }
            let Some(trait_name) = trait_id.name() else {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            };
            let interface = owner
                .public_items
                .iter()
                .find_map(|item| match item {
                    PublicItem::Trait(interface) if interface.name == trait_name => Some(interface),
                    _ => None,
                })
                .or_else(|| {
                    module
                        .trait_references
                        .iter()
                        .find(|reference| reference.declaration == instance.declaration)
                        .and_then(|reference| {
                            owner.trait_contracts.iter().find(|actual| {
                                actual.declaration == reference.declaration
                                    && actual.abi == reference.abi
                            })
                        })
                        .map(|actual| &actual.abi)
                });
            let Some(interface) = interface else {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            };
            if !verify::interface_contract_matches(table, interface, cancel) {
                return Err(BytecodeVerificationError::InvalidInterfaceTable);
            }
        }
        identity::validate_linked(
            module,
            &declarations,
            &resources.module_indices,
            |owner| owner == index || reachable.contains(&ModuleRef::new(owner)),
            cancel,
        )
        .map_err(identity::verification_error)?;
        let scope = resources.scope(&indices, cancel)?;
        evidence_scopes.push(scope.positions.clone());
        trait_bounds::verify_trait_bounds(index, Some(program), &resources, &scope, cancel)?;
        for instruction in module
            .functions
            .iter()
            .flat_map(|function| &function.instructions)
        {
            let target = match instruction {
                BytecodeInstruction::Call {
                    callee: CallTarget::ModuleFunction { module: target, .. },
                    ..
                }
                | BytecodeInstruction::Call {
                    callee: CallTarget::Shared { module: target, .. },
                    ..
                }
                | BytecodeInstruction::Call {
                    callee: CallTarget::InterfaceMethod { module: target, .. },
                    ..
                }
                | BytecodeInstruction::MakeInterface {
                    target: ConstructionTarget::Declared { module: target, .. },
                    ..
                } => Some(target),
                _ => None,
            };
            if let Some(target) = target
                && *target != ModuleRef::new(index)
                && !reachable.contains(target)
            {
                return Err(invalid());
            }
        }
        if module.functions.iter().any(|function| {
            function.metadata.debug.source_module.is_some_and(|origin| {
                origin != ModuleRef::new(index) && !reachable.contains(&origin)
            })
        }) {
            return Err(invalid());
        }
    }
    let mut reachable = HashSet::new();
    let mut pending = vec![program.root];
    while let Some(module) = pending.pop() {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        if reachable.insert(module) {
            pending.extend_from_slice(&program.modules[module.index()].dependencies);
        }
    }
    if reachable.len() != program.modules.len() {
        return Err(invalid());
    }
    let update_coverage = construction::verify(program, cancel)?;
    let scope = resources.scope(&(0..program.modules.len()).collect::<Vec<_>>(), cancel)?;
    let exports = exports::verify(program, &scope.catalog, cancel)?;
    updates::verify(
        &program.modules.iter().collect::<Vec<_>>(),
        &program.update_evidence,
        &scope.catalog,
        cancel,
    )
    .map_err(|cause| {
        if cause == UpdateError::Cancelled {
            BytecodeVerificationError::Cancelled
        } else {
            BytecodeVerificationError::UpdateEvidence(cause)
        }
    })?;
    identity::validate_evidence(
        &program.update_evidence,
        &declarations,
        &resources.module_indices,
        &evidence_scopes,
        cancel,
    )
    .map_err(|error| match error {
        DefinitionReferenceError::Cancelled => BytecodeVerificationError::Cancelled,
        DefinitionReferenceError::LimitExceeded => {
            BytecodeVerificationError::UpdateEvidence(UpdateError::LimitExceeded)
        }
        DefinitionReferenceError::InvalidContract => {
            BytecodeVerificationError::UpdateEvidence(UpdateError::InvalidEvidence)
        }
    })?;
    materialization::script_bodies(
        program
            .modules
            .iter()
            .flat_map(|module| &module.public_items)
            .filter_map(|item| match item {
                PublicItem::InterfaceTable(table) => Some(table.as_ref()),
                _ => None,
            }),
        program
            .modules
            .iter()
            .flat_map(|module| &module.functions)
            .filter_map(|function| function.identity.as_ref()),
        &program.update_evidence.sources,
        cancel,
    )
    .map_err(|_| {
        if cancel.check().is_err() {
            BytecodeVerificationError::Cancelled
        } else {
            BytecodeVerificationError::InvalidProgramGraph
        }
    })?;
    Ok(ProgramVerification {
        suspensions,
        exports,
        update_coverage,
    })
}

impl BytecodeProgram {
    pub fn dependency_fingerprints(
        &self,
    ) -> Result<Vec<DependencyFingerprint>, DefinitionReferenceError> {
        self.modules
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != self.root.index())
            .map(|(_, module)| {
                Ok(DependencyFingerprint {
                    module_id: module.identity.clone(),
                    fingerprint: ArtifactFingerprint::of_module(module)?,
                })
            })
            .collect()
    }
}

mod references;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod type_exports;
