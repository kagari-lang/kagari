//! Verified executable modules and concrete instance-to-module/function link bindings.
#[cfg(test)]
mod admission_tests;
mod applications;
pub(crate) mod bridges;
pub mod construction;
mod native;
mod proofs;
pub mod records;
mod render;
#[cfg(test)]
mod type_exports;
pub mod updates;

use crate::{
    function::{MirFunction, MirTy},
    ids::InstanceId,
    instruction::{
        CallTarget, ConstructionTarget as MirConstruction, Instruction, OperationResult,
    },
    passes::{OptLevel, PassOptions, optimize_with_budget},
    program::{construction::UpdateCoverage, proofs::ProofResources, records::MirProgram},
    verify::{
        MirVerificationError, VerificationBudget, VerifiedMirModule,
        ownership::{self, ProgramDeclarations},
        statics, verify_local_with_budget, verify_with_budget,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_exec::{
    abi::representation::semantic_representation,
    exec_types as abi,
    exec_types::{
        ConcreteFunctionIdentity, PublicItem, materialization,
        named::{correspondence::validate_inventory, origins},
        verify::trait_references_match,
    },
    exports::{
        ProgramExports, entry_function_matches, public_function_matches,
        public_generic_function_matches,
        type_validation::{TypeExportModule, TypeExportValidator},
    },
    host::external::bindings_match as external_bindings_match,
    layout::{
        LayoutValidationError,
        definition::{FieldProof, struct_matches},
    },
    updates::{
        UpdateEvidence,
        demands::{Coverage, Publication},
        limits::{MAX_APPLICATIONS, UpdateError},
    },
};
use kagari_types::{
    arithmetic::OverflowPolicy,
    ty::{Ty, TyKind, inheritance, substitution::TypeTransformError},
};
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
    overflow: OverflowPolicy,
    root: ModuleIdentity,
    modules: Vec<VerifiedMirModule>,
    bindings: HashMap<ConcreteFunctionIdentity, ProgramFunctionRef>,
    exports: ProgramExports,
    update_evidence: UpdateEvidence,
    update_coverage: UpdateCoverage,
}

impl VerifiedMirProgram {
    /// Runtime arithmetic policy used to optimize every module in this program.
    pub fn overflow(&self) -> OverflowPolicy {
        self.overflow
    }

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

    /// Verified products for the final retained-coverage check.
    pub fn update_coverage(&self) -> Coverage<'_> {
        Coverage {
            publication: Publication::verified(&self.update_evidence),
            methods: &self.update_coverage.methods,
            constructions: &self.update_coverage.constructions,
            layouts: &self.update_coverage.layouts,
            natives: &self.update_coverage.natives,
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
            overflow: self.overflow,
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
    link_program(input, None, cancel)
}

/// Verify and optimize an editable candidate, then link its final module seals.
/// The incoming update evidence describes the pre-optimization bodies.
pub fn optimize_program(
    input: MirProgram,
    options: &PassOptions,
    cancel: &CancellationToken,
) -> Result<VerifiedMirProgram, ProgramError> {
    link_program(
        input,
        (options.level != OptLevel::None).then_some(options),
        cancel,
    )
}

fn link_program(
    input: MirProgram,
    optimization: Option<&PassOptions>,
    cancel: &CancellationToken,
) -> Result<VerifiedMirProgram, ProgramError> {
    let MirProgram {
        overflow,
        root,
        modules: inputs,
        exports,
        mut update_evidence,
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
    if optimization.is_none()
        && !statics::valid(&inputs.iter().collect::<Vec<_>>(), &exports, cancel)
    {
        return Err(error(&root, ProgramErrorKind::InvalidGraph));
    }
    let mut input_budget = VerificationBudget::default();
    let mut final_budget = VerificationBudget::default();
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
        let invalid = |cause| error(&identity, ProgramErrorKind::Verification(cause));
        let module = if let Some(options) = optimization {
            let input =
                verify_local_with_budget(module, cancel, &mut input_budget).map_err(invalid)?;
            optimize_with_budget(input, overflow, options, cancel, &mut final_budget)
                .map_err(invalid)?
                .module
        } else {
            verify_with_budget(module, cancel, &mut final_budget)
                .map_err(invalid)?
                .seal()
        };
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
    let module_refs = modules.iter().map(|module| &**module).collect::<Vec<_>>();
    let inventory = ProgramDeclarations::collect(&module_refs, &indices, cancel).map_err(
        |(module, cause)| {
            error(
                module,
                ProgramErrorKind::Verification(ownership::reference_error(cause)),
            )
        },
    )?;
    if optimization.is_some() && !statics::valid(&module_refs, &exports, cancel) {
        return Err(error(&root, ProgramErrorKind::InvalidGraph));
    }
    if optimization.is_some() {
        update_evidence = updates::refresh_borrowed(&module_refs, &update_evidence, cancel)
            .map_err(|cause| error(&root, ProgramErrorKind::Updates(cause)))?;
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
    let mut proofs = ProofResources::new(&module_refs, cancel).map_err(|cause| {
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
        let closure: Vec<_> = module_refs
            .iter()
            .copied()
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
        let owner = |id: &DefinitionId| {
            let position = *indices.get(id.module())?;
            (position == index || dependencies.contains(&position)).then(|| &modules[position])
        };
        let definition = |id: &DefinitionId| {
            let owner = owner(id)?;
            abi::type_contract(&owner.identity, &owner.abi.public_items, id).or_else(|| {
                owner
                    .abi
                    .private_types
                    .iter()
                    .find(|record| &record.declaration == id)
                    .map(|record| &record.definition)
            })
        };
        for layout in &module.structures {
            let invalid = || {
                error(
                    &module.identity,
                    ProgramErrorKind::StructContract(layout.declaration.clone()),
                )
            };
            let ty = definition(&layout.declaration).ok_or_else(invalid)?;
            match struct_matches(layout, ty, FieldProof::Linked(&catalog), cancel) {
                Ok(true) => {}
                Err(TypeTransformError::Cancelled) => {
                    return Err(error(&module.identity, ProgramErrorKind::Cancelled));
                }
                _ => return Err(invalid()),
            }
        }
        applications::validate(
            module,
            &catalog,
            cancel,
            |id| {
                let owner = owner(id)?;
                abi::trait_contract(
                    &owner.identity,
                    &owner.abi.public_items,
                    &owner.abi.trait_contracts,
                    id,
                )
            },
            |id| definition(id).map(|record| (record.kind, record.generic_params.len())),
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
        let ancestry_contract = |id: &DefinitionId| {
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
        };
        for (caller, instruction) in module.functions.iter().flat_map(|caller| {
            caller.blocks.iter().flat_map(move |block| {
                block
                    .instructions
                    .iter()
                    .map(move |instruction| (caller, instruction))
            })
        }) {
            cancel
                .check()
                .map_err(|_| error(&module.identity, ProgramErrorKind::Cancelled))?;
            if let Instruction::UpcastInterface { source, target, .. } = instruction {
                let ancestry = inheritance::interface_upcast_targets(
                    source,
                    &Ty::interface(source.clone()),
                    cancel,
                    &ancestry_contract,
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
                                cancel,
                            )
                            .ok()
                    })
                    .is_some_and(|signature| {
                        signature.value_types_valid(&[], cancel)
                            && args.len() == signature.params.len()
                            && args.iter().zip(&signature.params).enumerate().all(
                                |(position, (arg, param))| {
                                    let Some(MirTy::Value(actual)) = caller.temp_type(arg.temp)
                                    else {
                                        return false;
                                    };
                                    if actual == param {
                                        return true;
                                    }
                                    let TyKind::Trait(source) = actual.kind() else {
                                        return false;
                                    };
                                    position == 0
                                        && contract.receiver.is_none()
                                        && inheritance::interface_upcast_targets(
                                            source,
                                            actual,
                                            cancel,
                                            &ancestry_contract,
                                        )
                                        .is_ok_and(|targets| targets.contains(&contract.interface))
                                },
                            )
                            && linked_result(caller, *dst, &signature.result)
                    });
                if !valid {
                    cancel
                        .check()
                        .map_err(|_| error(&module.identity, ProgramErrorKind::Cancelled))?;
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
                let table = indices
                    .get(implementation.module())
                    .filter(|target| **target == index || dependencies.contains(target))
                    .and_then(|target| {
                        modules[*target]
                            .abi
                            .public_items
                            .iter()
                            .find_map(|item| match item {
                                PublicItem::InterfaceTable(table)
                                    if table.key == *implementation =>
                                {
                                    Some(table)
                                }
                                _ => None,
                            })
                    });
                let valid = table.is_some_and(|table| {
                    catalog
                        .applied_interface_types(table, arguments, cancel)
                        .is_ok_and(|(receiver, interface)| {
                            caller.temp_type(dst.temp) == Some(MirTy::Value(&interface))
                                && caller.temp_type(value.temp) == Some(MirTy::Value(&receiver))
                        })
                });
                cancel
                    .check()
                    .map_err(|_| error(&module.identity, ProgramErrorKind::Cancelled))?;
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
                dst,
                callee: CallTarget::SourceFunction(contract),
                args,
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
                || args.len() != function.params.len()
                || args.iter().zip(&function.params).any(|(arg, param)| {
                    caller.temp_type(arg.temp) != function.local_type(param.local)
                })
                || !function
                    .semantic
                    .result
                    .as_ref()
                    .is_some_and(|result| linked_result(caller, *dst, result))
            {
                return Err(error(
                    &module.identity,
                    ProgramErrorKind::FunctionContract(contract.declaration.clone()),
                ));
            }
        }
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
    Ok(VerifiedMirProgram {
        overflow,
        root,
        modules,
        bindings,
        exports,
        update_evidence,
        update_coverage,
    })
}

fn linked_result(caller: &MirFunction, dst: OperationResult, result: &Ty) -> bool {
    dst.representation() == semantic_representation(result)
        && dst
            .value()
            .is_none_or(|value| caller.temp_type(value.temp) == Some(MirTy::Value(result)))
}
