//! Verified executable modules and concrete instance-to-module/function link bindings.
mod applications;
pub(crate) mod bridges;
pub mod construction;
mod native;
mod proofs;
pub mod records;
mod shared;
#[cfg(test)]
mod type_exports;
pub mod updates;

use crate::{
    ids::InstanceId,
    instruction::{CallTarget, ConstructionTarget as MirConstruction, Instruction},
    program::{construction::UpdateCoverage, proofs::ProofResources, records::MirProgram},
    verify::{
        MirVerificationError, ValidatedMirModule, VerificationBudget, VerifiedMirModule,
        ownership::{self, ProgramDeclarations},
        statics, verify_with_budget,
    },
};
use kagari_abi::representation::ValueType;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_contract::{
    contracts,
    declarations::TypeDefKind,
    exports::{
        ProgramExports, entry_function_matches, public_function_matches,
        public_generic_function_matches,
        type_validation::{TypeExportModule, TypeExportValidator},
    },
    host::external::bindings_match as external_bindings_match,
    layout::LayoutValidationError,
    representation::semantic_representation,
    types as abi,
    types::{
        ConcreteFunctionIdentity, PublicItem, materialization,
        named::{correspondence::validate_inventory, origins},
        verify::trait_references_match,
    },
    updates::{
        UpdateEvidence,
        demands::Coverage,
        limits::{MAX_APPLICATIONS, UpdateError},
    },
};
use kagari_types::ty::{Ty, inheritance, substitution::TypeTransformError};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgramFunctionRef {
    pub module: usize,
    pub function: InstanceId,
}

#[derive(Debug)]
pub enum ProgramErrorKind {
    Cancelled,
    InvalidGraph,
    InvalidExports,
    Updates(UpdateError),
    Verification(MirVerificationError),
    UnresolvedFunction(DefinitionId),
    FunctionContract(DefinitionId),
    StructContract(DefinitionId),
    EnumContract(DefinitionId),
    InterfaceContract(DefinitionId),
}

#[derive(Debug)]
pub struct ProgramError {
    pub module: Box<ModuleIdentity>,
    pub kind: ProgramErrorKind,
}

#[derive(Debug, Clone)]
pub struct VerifiedMirProgram {
    root: ModuleIdentity,
    modules: Vec<VerifiedMirModule>,
    bindings: HashMap<ConcreteFunctionIdentity, ProgramFunctionRef>,
    exports: ProgramExports,
    update_evidence: UpdateEvidence,
    update_coverage: UpdateCoverage,
}

impl VerifiedMirProgram {
    pub fn root(&self) -> &ModuleIdentity {
        &self.root
    }

    pub fn modules(&self) -> &[VerifiedMirModule] {
        &self.modules
    }

    /// Verified public paths and the separate root entry, in this Program's scope.
    pub fn exports(&self) -> &ProgramExports {
        &self.exports
    }

    /// Checked candidate products for compiler retained-demand planning.
    pub fn update_coverage(&self) -> Coverage<'_> {
        Coverage {
            evidence: &self.update_evidence,
            methods: &self.update_coverage.methods,
            constructions: &self.update_coverage.constructions,
            layouts: &self.update_coverage.layouts,
            natives: &[],
        }
    }

    pub fn update_evidence(&self) -> &UpdateEvidence {
        &self.update_evidence
    }

    pub fn function(&self, instance: &ConcreteFunctionIdentity) -> Option<ProgramFunctionRef> {
        self.bindings.get(instance).copied()
    }

    /// Transfer editable records while discarding program and module verification seals.
    pub fn into_unverified(self) -> MirProgram {
        MirProgram {
            root: self.root,
            exports: self.exports,
            update_evidence: self.update_evidence,
            modules: self
                .modules
                .into_iter()
                .map(VerifiedMirModule::into_unverified)
                .collect(),
        }
    }
}

/// Verify module records, exact declaration membership in each module's dependency
/// closure, and cross-module executable bindings. Names alone grant no authority.
pub fn verify_program(
    input: MirProgram,
    cancel: &CancellationToken,
) -> Result<VerifiedMirProgram, ProgramError> {
    let MirProgram {
        root,
        modules: inputs,
        exports,
        update_evidence,
    } = input;
    let error = |module: &ModuleIdentity, kind| ProgramError {
        module: Box::new(module.clone()),
        kind,
    };
    cancel
        .check()
        .map_err(|_| error(&root, ProgramErrorKind::Cancelled))?;
    let mut modules = Vec::with_capacity(inputs.len());
    let mut indices = HashMap::new();
    let mut bindings = HashMap::new();
    let mut layouts = HashMap::new();
    let mut enum_layouts = HashMap::new();
    for (index, module) in inputs.iter().enumerate() {
        cancel
            .check()
            .map_err(|_| error(&module.identity, ProgramErrorKind::Cancelled))?;
        if indices.insert(module.identity.clone(), index).is_some() {
            return Err(error(&module.identity, ProgramErrorKind::InvalidGraph));
        }
    }
    let inventory =
        ProgramDeclarations::collect(&inputs, &indices, cancel).map_err(|(module, cause)| {
            error(
                module,
                ProgramErrorKind::Verification(ownership::reference_error(cause)),
            )
        })?;
    if !statics::valid(&inputs, &exports, cancel) {
        return Err(error(&root, ProgramErrorKind::InvalidGraph));
    }
    let mut budget = VerificationBudget::default();
    for (index, module) in inputs.into_iter().enumerate() {
        cancel
            .check()
            .map_err(|_| error(&module.identity, ProgramErrorKind::Cancelled))?;
        if module
            .dependencies
            .iter()
            .any(|dependency| !indices.contains_key(dependency))
        {
            return Err(error(&module.identity, ProgramErrorKind::InvalidGraph));
        }
        let identity = module.identity.clone();
        let module = verify_with_budget(module, cancel, &mut budget)
            .map_err(|cause| error(&identity, ProgramErrorKind::Verification(cause)))?;
        for layout in &module.structures {
            cancel
                .check()
                .map_err(|_| error(&identity, ProgramErrorKind::Cancelled))?;
            if let Some(previous) = layouts.insert(
                (layout.declaration.clone(), layout.arguments.clone()),
                layout.clone(),
            ) && previous != *layout
            {
                return Err(error(
                    &identity,
                    ProgramErrorKind::StructContract(layout.declaration.clone()),
                ));
            }
        }
        for layout in &module.enumerations {
            cancel
                .check()
                .map_err(|_| error(&identity, ProgramErrorKind::Cancelled))?;
            if let Some(previous) = enum_layouts.insert(
                (layout.declaration.clone(), layout.arguments.clone()),
                layout.clone(),
            ) && previous != *layout
            {
                return Err(error(
                    &identity,
                    ProgramErrorKind::EnumContract(layout.declaration.clone()),
                ));
            }
        }
        for function in &module.functions {
            let instance = function.instance.clone();
            if bindings
                .insert(
                    instance.clone(),
                    ProgramFunctionRef {
                        module: index,
                        function: function.id,
                    },
                )
                .is_some()
            {
                return Err(error(
                    &identity,
                    ProgramErrorKind::FunctionContract(instance.declaration.clone()),
                ));
            }
        }
        modules.push(module);
    }
    validate_inventory(
        modules
            .iter()
            .flat_map(|module| &module.abi.named_declarations),
        cancel,
    )
    .map_err(|cause| {
        error(
            &root,
            ProgramErrorKind::Verification(ownership::reference_error(cause)),
        )
    })?;
    let Some(root_index) = indices.get(&root).copied() else {
        return Err(error(&root, ProgramErrorKind::InvalidGraph));
    };
    let mut reachable = HashSet::new();
    let mut pending = vec![root_index];
    while let Some(index) = pending.pop() {
        cancel
            .check()
            .map_err(|_| error(&root, ProgramErrorKind::Cancelled))?;
        if reachable.insert(index) {
            pending.extend(modules[index].dependencies.iter().map(|id| indices[id]));
        }
    }
    if reachable.len() != modules.len() {
        return Err(error(&root, ProgramErrorKind::InvalidGraph));
    }
    let evidence_error = |module, cause: DefinitionReferenceError| {
        error(
            module,
            if cause == DefinitionReferenceError::Cancelled {
                ProgramErrorKind::Cancelled
            } else {
                ProgramErrorKind::Updates(cause.into())
            },
        )
    };
    if update_evidence.bodies.len() > MAX_APPLICATIONS
        || update_evidence.targets.len() > MAX_APPLICATIONS
    {
        return Err(evidence_error(
            &root,
            DefinitionReferenceError::LimitExceeded,
        ));
    }
    let mut evidence_scopes = Vec::with_capacity(modules.len());
    let mut proofs = ProofResources::new(&modules, cancel).map_err(|cause| {
        error(
            &root,
            match cause {
                TypeTransformError::Cancelled => ProgramErrorKind::Cancelled,
                _ => ProgramErrorKind::InvalidGraph,
            },
        )
    })?;
    // Calls may follow public facades, so their owner can be a transitive dependency.
    for (index, module) in modules.iter().enumerate() {
        let mut dependencies = HashSet::new();
        let mut pending = module
            .dependencies
            .iter()
            .map(|id| indices[id])
            .collect::<Vec<_>>();
        while let Some(dependency) = pending.pop() {
            cancel
                .check()
                .map_err(|_| error(&module.identity, ProgramErrorKind::Cancelled))?;
            if dependencies.insert(dependency) {
                pending.extend(
                    modules[dependency]
                        .dependencies
                        .iter()
                        .map(|id| indices[id]),
                );
            }
        }
        inventory
            .validate_in_closure(&**module, index, &dependencies, cancel)
            .map_err(|cause| {
                error(
                    &module.identity,
                    ProgramErrorKind::Verification(ownership::reference_error(cause)),
                )
            })?;
        let closure: Vec<_> = modules
            .iter()
            .enumerate()
            .filter_map(|(owner, module)| {
                (owner == index || dependencies.contains(&owner)).then_some(module)
            })
            .collect();
        if !trait_references_match(
            &module.abi.trait_references,
            |id| {
                closure.iter().find_map(|owner| {
                    abi::trait_contract(
                        &owner.identity,
                        &owner.abi.public_items,
                        &owner.abi.trait_contracts,
                        &id,
                    )
                })
            },
            cancel,
        )
        .map_err(|cause| {
            error(
                &module.identity,
                match cause {
                    LayoutValidationError::Cancelled => ProgramErrorKind::Cancelled,
                    _ => ProgramErrorKind::InvalidGraph,
                },
            )
        })? {
            return Err(error(&module.identity, ProgramErrorKind::InvalidGraph));
        }
        if !external_bindings_match(
            &module.external_types,
            |id| {
                closure.iter().find_map(|owner| {
                    abi::type_contract(&owner.identity, &owner.abi.public_items, &id)
                })
            },
            cancel,
        )
        .map_err(|cause| {
            error(
                &module.identity,
                match cause {
                    LayoutValidationError::Cancelled => ProgramErrorKind::Cancelled,
                    _ => ProgramErrorKind::InvalidGraph,
                },
            )
        })? {
            return Err(error(&module.identity, ProgramErrorKind::InvalidGraph));
        }
        applications::validate(
            module,
            cancel,
            |id| {
                let owner = *indices.get(id.module())?;
                if owner != index && !dependencies.contains(&owner) {
                    return None;
                }
                let owner = &modules[owner];
                abi::trait_contract(
                    &owner.identity,
                    &owner.abi.public_items,
                    &owner.abi.trait_contracts,
                    id,
                )
            },
            |id| {
                closure.iter().find_map(|owner| {
                    abi::type_contract(&owner.identity, &owner.abi.public_items, id)
                        .or_else(|| {
                            owner
                                .abi
                                .private_types
                                .iter()
                                .find(|record| &record.declaration == id)
                                .map(|record| &record.definition)
                        })
                        .map(|record| (record.kind, record.generic_params.len()))
                        .or_else(|| {
                            owner
                                .enumerations
                                .iter()
                                .find(|layout| &layout.declaration == id)
                                .map(|layout| (TypeDefKind::Enum, layout.arguments.len()))
                        })
                        .or_else(|| {
                            owner
                                .structures
                                .iter()
                                .find(|layout| &layout.declaration == id)
                                .map(|layout| (TypeDefKind::Struct, layout.arguments.len()))
                        })
                })
            },
        )
        .map_err(|cause| {
            error(
                &module.identity,
                match cause {
                    TypeTransformError::Cancelled => ProgramErrorKind::Cancelled,
                    _ => ProgramErrorKind::InvalidGraph,
                },
            )
        })?;
        for request in &module.interface_instances {
            let valid = indices
                .get(request.key.module())
                .filter(|owner| **owner == index || dependencies.contains(owner))
                .is_some_and(|owner| {
                    modules[*owner].abi.public_items.iter().any(|item| {
                        let PublicItem::InterfaceTable(table) = item else {
                            return false;
                        };
                        table.key == request.key
                            && table
                                .instantiate(&request.arguments, &table.generic_params)
                                .is_some()
                    })
                });
            if !valid {
                return Err(error(
                    &module.identity,
                    request.key.authored().cloned().map_or(
                        ProgramErrorKind::InvalidGraph,
                        ProgramErrorKind::InterfaceContract,
                    ),
                ));
            }
        }
        for function in &module.functions {
            if function.debug.source_module.as_ref().is_some_and(|origin| {
                !indices
                    .get(origin)
                    .is_some_and(|owner| *owner == index || dependencies.contains(owner))
            }) {
                return Err(error(&module.identity, ProgramErrorKind::InvalidGraph));
            }
        }
        for (function, instruction) in module.functions.iter().flat_map(|function| {
            function
                .blocks
                .iter()
                .flat_map(|block| &block.instructions)
                .map(move |instruction| (function, instruction))
        }) {
            cancel
                .check()
                .map_err(|_| error(&module.identity, ProgramErrorKind::Cancelled))?;
            if let Instruction::UpcastInterface { source, target, .. } = instruction {
                let ancestry = inheritance::interface_upcast_targets(
                    source,
                    &Ty::Trait(source.clone()),
                    cancel,
                    &|id| {
                        let owner = *indices.get(id.module())?;
                        if owner != index && !dependencies.contains(&owner) {
                            return None;
                        }
                        let abi = &modules[owner].abi;
                        abi::trait_contract(
                            &modules[owner].identity,
                            &abi.public_items,
                            &abi.trait_contracts,
                            id,
                        )
                        .map(|record| record.ancestry())
                    },
                );
                if !ancestry.is_ok_and(|parents| parents.contains(target)) {
                    return Err(error(
                        &module.identity,
                        ProgramErrorKind::InterfaceContract(target.declaration.clone()),
                    ));
                }
                continue;
            }
            if let Instruction::Call {
                dst,
                callee: CallTarget::InterfaceMethod(contract),
                args,
            } = instruction
            {
                let valid = indices
                    .get(contract.interface.declaration.module())
                    .filter(|target| **target == index || dependencies.contains(target))
                    .and_then(|target| {
                        let owner = &modules[*target];
                        contract
                            .signature_in(
                                &owner.identity,
                                &owner.abi.public_items,
                                &owner.abi.trait_contracts,
                                &Default::default(),
                            )
                            .ok()
                            .and_then(|signature| {
                                signature.physical_types(
                                    function
                                        .semantic
                                        .generic
                                        .as_ref()
                                        .map_or(&[], |body| body.parameters.as_slice()),
                                    &Default::default(),
                                )
                            })
                    })
                    .is_some_and(|(params, return_type)| {
                        args.len() == params.len()
                            && args.iter().zip(params).all(|(arg, param)| arg.ty == param)
                            && contracts::verify_call_dst(dst.map(|value| value.ty), return_type)
                                .is_ok()
                    });
                if !valid {
                    return Err(error(
                        &module.identity,
                        ProgramErrorKind::InterfaceContract(contract.interface.declaration.clone()),
                    ));
                }
                continue;
            }
            if let Instruction::MakeInterface {
                dst,
                value,
                target:
                    MirConstruction::Declared {
                        implementation,
                        arguments,
                        ..
                    },
            } = instruction
            {
                let valid = indices
                    .get(implementation.module())
                    .filter(|target| **target == index || dependencies.contains(target))
                    .and_then(|target| {
                        modules[*target].abi.public_items.iter().find_map(|item| {
                            if let PublicItem::InterfaceTable(table) = item
                                && table.key == *implementation
                            {
                                table.instantiate(
                                    arguments,
                                    function
                                        .semantic
                                        .generic
                                        .as_ref()
                                        .map_or(&[], |body| &body.parameters),
                                )
                            } else {
                                None
                            }
                        })
                    })
                    .is_some_and(|table| {
                        dst.ty == ValueType::HeapObject
                            && value.ty == semantic_representation(&table.for_type)
                            && table.generic_params.is_empty()
                    });
                if !valid {
                    return Err(error(
                        &module.identity,
                        implementation.authored().cloned().map_or(
                            ProgramErrorKind::InvalidGraph,
                            ProgramErrorKind::InterfaceContract,
                        ),
                    ));
                }
                continue;
            }
            let Instruction::Call {
                callee: CallTarget::SourceFunction(contract),
                ..
            } = instruction
            else {
                continue;
            };
            let key = ConcreteFunctionIdentity {
                generated: None,
                declaration: contract.declaration.clone(),
                arguments: contract.arguments.clone(),
            };
            let target = bindings.get(&key).ok_or_else(|| {
                error(
                    &module.identity,
                    ProgramErrorKind::UnresolvedFunction(contract.declaration.clone()),
                )
            })?;
            if target.module == index || !dependencies.contains(&target.module) {
                return Err(error(
                    &module.identity,
                    ProgramErrorKind::UnresolvedFunction(contract.declaration.clone()),
                ));
            }
            let function = &modules[target.module].functions[target.function.index()];
            if function
                .params
                .iter()
                .map(|p| p.ty)
                .ne(contract.params.iter().copied())
                || function.return_type != contract.return_type
                || function.effects.may_suspend
            {
                return Err(error(
                    &module.identity,
                    ProgramErrorKind::FunctionContract(contract.declaration.clone()),
                ));
            }
        }
        let visible = (0..modules.len())
            .filter(|owner| *owner == index || dependencies.contains(owner))
            .collect();
        let (visible, catalog) = proofs.scope(visible, cancel).map_err(|cause| {
            error(
                &module.identity,
                match cause {
                    TypeTransformError::Cancelled => ProgramErrorKind::Cancelled,
                    _ => ProgramErrorKind::InvalidGraph,
                },
            )
        })?;
        evidence_scopes.push(visible);
        origins::validate(
            &catalog,
            &module.abi.function_origins,
            &module.identity,
            cancel,
            module
                .functions
                .iter()
                .map(|function| (&function.instance, &function.semantic)),
            |id| {
                closure
                    .iter()
                    .flat_map(|module| &module.abi.named_declarations)
                    .find(|record| record.declaration == id)
            },
        )
        .map_err(|cause| {
            error(
                &module.identity,
                match cause {
                    TypeTransformError::Cancelled => ProgramErrorKind::Cancelled,
                    _ => ProgramErrorKind::InvalidGraph,
                },
            )
        })?;
        if !native::validate(module, &closure, &catalog, cancel).map_err(|cause| {
            error(
                &module.identity,
                match cause {
                    TypeTransformError::Cancelled => ProgramErrorKind::Cancelled,
                    _ => ProgramErrorKind::InvalidGraph,
                },
            )
        })? {
            return Err(error(&module.identity, ProgramErrorKind::InvalidGraph));
        }
    }
    cancel
        .check()
        .map_err(|_| error(&root, ProgramErrorKind::Cancelled))?;
    let (_, export_catalog) =
        proofs
            .scope((0..modules.len()).collect(), cancel)
            .map_err(|cause| {
                error(
                    &root,
                    match cause {
                        TypeTransformError::Cancelled => ProgramErrorKind::Cancelled,
                        _ => ProgramErrorKind::InvalidExports,
                    },
                )
            })?;
    drop(proofs);
    let update_coverage = construction::verify_closed_interfaces(
        &modules.iter().map(|module| &**module).collect::<Vec<_>>(),
        cancel,
    )
    .map_err(|cause| {
        error(
            &root,
            match cause {
                TypeTransformError::Cancelled => ProgramErrorKind::Cancelled,
                _ => ProgramErrorKind::InvalidGraph,
            },
        )
    })?;
    let types = TypeExportValidator::new(
        modules.iter().map(|module| TypeExportModule {
            identity: &module.identity,
            public_items: &module.abi.public_items,
            private_types: &module.abi.private_types,
            structures: &module.structures,
        }),
        &export_catalog,
        cancel,
    )
    .map_err(|cause| {
        error(
            &root,
            match cause {
                TypeTransformError::Cancelled => ProgramErrorKind::Cancelled,
                _ => ProgramErrorKind::InvalidExports,
            },
        )
    })?;
    let mut generic_declarations = HashSet::new();
    for module in &modules {
        for record in &module.abi.named_declarations {
            cancel
                .check()
                .map_err(|_| error(&root, ProgramErrorKind::Cancelled))?;
            if public_generic_function_matches(record, &module.identity, &module.abi.public_items) {
                generic_declarations.insert(&record.declaration);
            }
        }
    }
    exports
        .validate(
            &root,
            cancel,
            |id, entry| {
                if !entry && generic_declarations.contains(id) {
                    return true;
                }
                let instance = ConcreteFunctionIdentity {
                    generated: None,
                    declaration: id.clone(),
                    arguments: vec![],
                };
                let Some(binding) = bindings.get(&instance) else {
                    return false;
                };
                let owner = &modules[binding.module];
                let function = &owner.functions[binding.function.index()];
                if entry {
                    function.params.is_empty()
                        && entry_function_matches(
                            id,
                            &owner.abi.public_items,
                            &owner.abi.native_declarations,
                            &function.semantic,
                        )
                } else {
                    public_function_matches(
                        id,
                        &owner.identity,
                        &owner.abi.public_items,
                        &function.semantic,
                    )
                }
            },
            |export| types.validate(export).is_ok(),
        )
        .map_err(|_| {
            error(
                &root,
                if cancel.check().is_err() {
                    ProgramErrorKind::Cancelled
                } else {
                    ProgramErrorKind::InvalidExports
                },
            )
        })?;
    drop(types);
    updates::verify(
        &modules.iter().map(|module| &**module).collect::<Vec<_>>(),
        &update_evidence,
        &export_catalog,
        cancel,
    )
    .map_err(|cause| {
        error(
            &root,
            if cause == UpdateError::Cancelled {
                ProgramErrorKind::Cancelled
            } else {
                ProgramErrorKind::Updates(cause)
            },
        )
    })?;
    // Update admission has reconciled body placement and bounded the complete evidence.
    inventory
        .validate_evidence(&update_evidence, &evidence_scopes, &root, cancel)
        .map_err(|(owner, cause)| evidence_error(owner, cause))?;
    materialization::script_bodies(
        modules
            .iter()
            .flat_map(|module| &module.abi.public_items)
            .filter_map(|item| match item {
                PublicItem::InterfaceTable(table) => Some(table.as_ref()),
                _ => None,
            }),
        modules
            .iter()
            .flat_map(|module| &module.functions)
            .map(|function| &function.instance),
        &update_evidence.sources,
        cancel,
    )
    .map_err(|_| {
        error(
            &root,
            if cancel.check().is_err() {
                ProgramErrorKind::Cancelled
            } else {
                ProgramErrorKind::InvalidGraph
            },
        )
    })?;
    drop(export_catalog);
    let modules = modules.into_iter().map(ValidatedMirModule::seal).collect();
    Ok(VerifiedMirProgram {
        root,
        modules,
        bindings,
        exports,
        update_evidence,
        update_coverage,
    })
}
