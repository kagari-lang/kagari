//! Verified executable modules and concrete instance-to-module/function link bindings.
#[cfg(test)]
mod admission_tests;
mod applications;
pub(crate) mod bridges;
mod changes;
pub mod construction;
mod native;
pub mod records;
mod render;
#[cfg(test)]
mod type_exports;
pub mod updates;
mod views;
mod visibility;

use crate::{
    function::{MirFunction, MirTy},
    ids::InstanceId,
    instruction::{
        CallTarget, ConstructionTarget as MirConstruction, Instruction, OperationResult,
    },
    passes::{OptLevel, OptimizationInput, PassOptions},
    program::{
        construction::ConstructionDemands,
        records::{InterfaceView, MirProgram},
        visibility::Visibility,
    },
    verify::{
        MirVerificationError, VerifiedMirModule,
        ownership::{self, ProgramDeclarations},
        statics, verify_mir, verify_module,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
    observe,
    parallel::try_for_each_ordered,
};
use kagari_exec::{
    abi::representation::semantic_representation,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication, PublicItem, materialization,
        named::{correspondence::validate_inventory, origins},
    },
    exports::{
        ProgramExports, entry_function_matches, public_function_matches,
        public_generic_function_matches,
        type_validation::{TypeExportModule, TypeExportValidator},
    },
    host::external::bindings_match as external_bindings_match,
    layout::LayoutValidationError,
    updates::{CanonicalInstruction, UpdateError, UpdateEvidence},
};
use kagari_types::{
    arithmetic::OverflowPolicy,
    ty::{NominalTy, Ty, TyKind, substitution::TypeTransformError},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    num::NonZeroUsize,
    ops::Deref,
};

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
    contents: MirChanges,
}

/// Locally verified bodies and their symbolic references. Only a linked
/// program or an independently admitted Compact patch can be executed.
#[derive(Debug, Clone)]
pub struct MirChanges {
    overflow: OverflowPolicy,
    root: ModuleIdentity,
    modules: Vec<VerifiedMirModule>,
    bindings: HashMap<ConcreteFunctionIdentity, ProgramFunctionRef>,
    interface_views: BTreeMap<NominalTy, InterfaceView>,
    exports: ProgramExports,
    update_evidence: UpdateEvidence,
}

impl Deref for VerifiedMirProgram {
    type Target = MirChanges;

    fn deref(&self) -> &Self::Target {
        &self.contents
    }
}

impl MirChanges {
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

    /// Return the closed immediate parents and ordered slots of this value view.
    pub fn interface_view(&self, application: &NominalTy) -> Option<&InterfaceView> {
        self.interface_views.get(application)
    }

    /// Public paths and the separate root entry supplied by these modules.
    pub fn exports(&self) -> &ProgramExports {
        &self.exports
    }

    pub fn update_evidence(&self) -> &UpdateEvidence {
        &self.update_evidence
    }

    pub fn function(&self, instance: &ConcreteFunctionIdentity) -> Option<ProgramFunctionRef> {
        self.bindings.get(instance).copied()
    }
}

impl VerifiedMirProgram {
    /// Transfer editable records while discarding program and module verification seals.
    pub fn into_unverified(self, cancel: &CancellationToken) -> Result<MirProgram, UpdateError> {
        let modules = self
            .contents
            .modules
            .into_iter()
            .map(VerifiedMirModule::into_unverified)
            .collect::<Vec<_>>();
        Ok(MirProgram {
            overflow: self.contents.overflow,
            root: self.contents.root,
            exports: self.contents.exports,
            interface_views: self.contents.interface_views,
            update_evidence: updates::editable(&modules, self.contents.update_evidence, cancel)?,
            modules,
        })
    }
}

/// Verify module records, exact declaration membership in each module's dependency
/// closure, and cross-module executable bindings. Names alone grant no authority.
pub fn verify_program(
    input: MirProgram,
    cancel: &CancellationToken,
) -> Result<VerifiedMirProgram, ProgramError> {
    link_editable(input, None, cancel)
}

/// Verify and optimize an editable candidate, then link its final module seals.
/// The incoming update evidence describes the pre-optimization bodies.
pub fn optimize_program(
    input: MirProgram,
    options: &PassOptions,
    cancel: &CancellationToken,
) -> Result<VerifiedMirProgram, ProgramError> {
    link_editable(
        input,
        (options.level != OptLevel::None).then_some(options),
        cancel,
    )
}

/// Owned source evidence and its matching pass policy. No checked source
/// borrows survive this boundary. Only verification can admit the result.
pub struct PreparedProgram {
    input: MirProgram<UpdateEvidence>,
    optimization: Option<PassOptions>,
}

impl PreparedProgram {
    /// Verify the original bodies, apply the selected passes and link.
    pub fn verify(
        self,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<VerifiedMirProgram, ProgramError> {
        link_program(self.input, self.optimization.as_ref(), None, jobs, cancel)
    }
}

/// Capture requirements from the same owned bodies that will be optimized.
pub fn prepare_program(
    input: MirProgram<updates::EvidenceInputs>,
    options: &PassOptions,
    associations: &[(DefinitionId, ConcreteFunctionIdentity)],
    complete: impl FnOnce(&mut updates::Completion<'_>) -> Result<(), UpdateError>,
    cancel: &CancellationToken,
) -> Result<PreparedProgram, ProgramError> {
    let MirProgram {
        overflow,
        root,
        modules,
        interface_views,
        exports,
        update_evidence,
    } = input;
    let evidence_error = |cause| ProgramError {
        module: Box::new(root.clone()),
        kind: update_error(cause),
    };
    let _stage = observe::span("mir.evidence");
    let update_evidence = updates::capture_before_optimization(
        &modules,
        update_evidence,
        associations,
        options.level != OptLevel::None,
        complete,
        cancel,
    )
    .map_err(evidence_error)?;
    Ok(PreparedProgram {
        input: MirProgram {
            overflow,
            root,
            modules,
            interface_views,
            exports,
            update_evidence,
        },
        optimization: (options.level != OptLevel::None).then(|| options.clone()),
    })
}

fn update_error(cause: UpdateError) -> ProgramErrorKind {
    if cause == UpdateError::Cancelled {
        ProgramErrorKind::Cancelled
    } else {
        ProgramErrorKind::Updates(cause)
    }
}

fn link_editable(
    input: MirProgram,
    optimization: Option<&PassOptions>,
    cancel: &CancellationToken,
) -> Result<VerifiedMirProgram, ProgramError> {
    let MirProgram {
        root,
        overflow,
        modules,
        exports,
        interface_views,
        update_evidence,
    } = input;
    let updates::EditableEvidence {
        publication,
        listings,
    } = update_evidence;
    link_program(
        MirProgram {
            root,
            overflow,
            modules,
            exports,
            interface_views,
            update_evidence: publication,
        },
        optimization,
        Some(listings),
        NonZeroUsize::MIN,
        cancel,
    )
}

fn link_program(
    input: MirProgram<UpdateEvidence>,
    optimization: Option<&PassOptions>,
    mut listings: Option<Vec<Vec<CanonicalInstruction>>>,
    jobs: NonZeroUsize,
    cancel: &CancellationToken,
) -> Result<VerifiedMirProgram, ProgramError> {
    let MirProgram {
        overflow,
        root,
        modules: inputs,
        interface_views,
        exports,
        mut update_evidence,
    } = input;
    let error = |module: &ModuleIdentity, kind| ProgramError {
        module: Box::new(module.clone()),
        // Visibility callbacks return Option or bool. A cancelled search
        // never becomes a spurious missing-owner diagnostic.
        kind: if cancel.check().is_err() {
            ProgramErrorKind::Cancelled
        } else {
            kind
        },
    };
    cancel
        .check()
        .map_err(|_| error(&root, ProgramErrorKind::Cancelled))?;
    let _stage = observe::span("mir.link");
    let mut modules = Vec::with_capacity(inputs.len());
    let mut indices = HashMap::new();
    let mut bindings = HashMap::new();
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
    let _stage = observe::span("mir.inputs");
    let mut pending = Vec::new();
    let workers = try_for_each_ordered(
        jobs,
        inputs.into_iter(),
        |_: &mut (), module| {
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
            if optimization.is_some() {
                verify_mir(module, cancel).map_err(invalid)
            } else {
                Ok(verify_module(module, cancel).map_err(invalid)?.seal())
            }
        },
        |checked| {
            if let Some(options) = optimization {
                pending.push(OptimizationInput::new(checked, options));
            } else {
                modules.push(checked);
            }
            Ok(())
        },
    )?;
    observe::peak("mir.input_workers", workers);
    drop(_stage);
    // Validate every original module and any editable evidence before
    // transforming the first body. Only the original records are needed here.
    if optimization.is_some()
        && let Some(listings) = listings.take()
    {
        let input_refs = pending
            .iter()
            .map(OptimizationInput::module)
            .collect::<Vec<_>>();
        updates::verify(&input_refs, &update_evidence, &listings, cancel)
            .map_err(|cause| error(&root, update_error(cause)))?;
    }
    let verified = if optimization.is_some() {
        let declared = OptimizationInput::run_all(pending, overflow, jobs, cancel, &mut modules)
            .map_err(|(identity, cause)| error(&identity, ProgramErrorKind::Verification(cause)))?;
        Some(ProgramDeclarations::from_verified(&indices, declared))
    } else {
        None
    };
    let mut layouts = HashMap::new();
    let mut enum_layouts = HashMap::new();
    for (index, module) in modules.iter().enumerate() {
        let identity = &module.identity;
        for layout in &module.structures {
            cancel
                .check()
                .map_err(|_| error(identity, ProgramErrorKind::Cancelled))?;
            if let Some(previous) =
                layouts.insert((&layout.declaration, layout.arguments.as_slice()), layout)
                && previous != layout
            {
                return Err(error(
                    identity,
                    ProgramErrorKind::StructContract(layout.declaration.clone()),
                ));
            }
        }
        for layout in &module.enumerations {
            cancel
                .check()
                .map_err(|_| error(identity, ProgramErrorKind::Cancelled))?;
            if let Some(previous) =
                enum_layouts.insert((&layout.declaration, layout.arguments.as_slice()), layout)
                && previous != layout
            {
                return Err(error(
                    identity,
                    ProgramErrorKind::EnumContract(layout.declaration.clone()),
                ));
            }
        }
        for function in &module.functions {
            cancel
                .check()
                .map_err(|_| error(identity, ProgramErrorKind::Cancelled))?;
            let instance = &function.instance;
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
                    identity,
                    ProgramErrorKind::FunctionContract(instance.declaration.clone()),
                ));
            }
        }
    }
    drop(layouts);
    drop(enum_layouts);
    let module_refs = modules.iter().map(|module| &**module).collect::<Vec<_>>();
    let inventory = if let Some(verified) = verified {
        verified
    } else {
        // Unoptimized admission checks layout and binding conflicts first.
        ProgramDeclarations::collect(&module_refs, &indices, cancel).map_err(
            |(module, cause)| {
                error(
                    module,
                    ProgramErrorKind::Verification(ownership::reference_error(cause)),
                )
            },
        )?
    };
    if optimization.is_some() && !statics::valid(&module_refs, &exports, cancel) {
        return Err(error(&root, ProgramErrorKind::InvalidGraph));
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
    let cancelled = |module| error(module, ProgramErrorKind::Cancelled);
    let reachable = Visibility::new(root_index, false, &module_refs, &indices, cancel)
        .modules()
        .count();
    cancel.check().map_err(|_| cancelled(&root))?;
    if reachable != modules.len() {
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
    views::validate(&interface_views, &module_refs, &indices, cancel)
        .map_err(|kind| error(&root, kind))?;
    if optimization.is_some() {
        update_evidence = updates::refresh_borrowed(&module_refs, update_evidence, None, cancel)
            .map_err(|cause| error(&root, update_error(cause)))?;
    }
    let scoped_evidence = inventory
        .evidence_by_module(&update_evidence, cancel)
        .map_err(|(owner, cause)| evidence_error(owner, cause))?;
    let types = TypeExportValidator::new(
        module_refs.iter().map(|module| TypeExportModule {
            identity: &module.identity,
            public_items: &module.abi.public_items,
            private_types: &module.abi.private_types,
            trait_contracts: &module.abi.trait_contracts,
            structures: &module.structures,
        }),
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
    let mut named = HashMap::new();
    if modules
        .iter()
        .any(|module| !module.abi.function_origins.is_empty())
    {
        for module in &modules {
            for record in &module.abi.named_declarations {
                cancel.check().map_err(|_| cancelled(&module.identity))?;
                named.entry(&record.declaration).or_insert(record);
            }
        }
    }
    // Local ABI validation has already proved key uniqueness and ownership.
    // Use the same public-item walk for exports and all visible table uses.
    let mut tables = HashMap::new();
    let mut generic_declarations = HashSet::new();
    let mut public_data = HashSet::new();
    let mut public_functions = Vec::with_capacity(modules.len());
    for module in &modules {
        let mut functions = HashMap::new();
        for item in &module.abi.public_items {
            cancel
                .check()
                .map_err(|_| error(&root, ProgramErrorKind::Cancelled))?;
            let kind = match item {
                PublicItem::InterfaceTable(table) => {
                    tables.insert(&table.key, table.as_ref());
                    continue;
                }
                PublicItem::Const(_) => DefinitionKind::Const,
                PublicItem::Static(_) => DefinitionKind::Static,
                PublicItem::Function(function) => {
                    functions.insert(function.signature.name.as_str(), function);
                    continue;
                }
                _ => continue,
            };
            public_data.insert((&module.identity, kind, item.name()));
        }
        for record in &module.abi.named_declarations {
            cancel
                .check()
                .map_err(|_| error(&root, ProgramErrorKind::Cancelled))?;
            let public = record
                .declaration
                .name()
                .and_then(|name| functions.get(name).copied());
            if public_generic_function_matches(record, &module.identity, public) {
                generic_declarations.insert(&record.declaration);
            }
        }
        public_functions.push(functions);
    }
    let mut demands = ConstructionDemands::default();
    let mut retained = HashSet::new();
    let invalid_construction = |_| error(&root, ProgramErrorKind::InvalidGraph);
    // Calls may follow public facades, so their owner can be a transitive dependency.
    for (index, (module, evidence)) in modules.iter().zip(scoped_evidence).enumerate() {
        let dependencies = Visibility::new(
            index,
            index == root_index || module.dependencies.contains(&root),
            &module_refs,
            &indices,
            cancel,
        );
        let visible = |position| dependencies.contains(position);
        let visible_module = |id: &ModuleIdentity| {
            let position = *indices.get(id)?;
            dependencies
                .contains(position)
                .then_some(module_refs[position])
        };
        let owner = |id: &DefinitionId| visible_module(id.module());
        inventory
            .validate_in_closure(&**module, visible, cancel)
            .map_err(|cause| {
                error(
                    &module.identity,
                    ProgramErrorKind::Verification(ownership::reference_error(cause)),
                )
            })?;
        if !external_bindings_match(
            &module.external_types,
            |id| owner(&id).and_then(|_| types.public_definition(&id)),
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
        let definition = |id: &DefinitionId| owner(id).and_then(|_| types.definition(id));
        let lookup = |id: &DefinitionId| owner(id).and_then(|_| types.trait_definition(id));
        let accepts_parent = |source: &NominalTy, target: &NominalTy| {
            owner(&target.declaration).is_some()
                && views::reaches(&interface_views, source, target, cancel)
        };
        applications::verify_members(module, cancel, definition)
            .map_err(|kind| error(&module.identity, kind))?;
        applications::validate(module, cancel, lookup, |id| {
            definition(id).map(|record| (record.kind, record.generic_params.len()))
        })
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
            cancel.check().map_err(|_| cancelled(&module.identity))?;
            if request.key.module() == &module.identity {
                retained.insert(request);
            }
            let valid = visible_module(request.key.module()).is_some()
                && tables
                    .get(&request.key)
                    .is_some_and(|table| table.instantiate(&request.arguments, &[]).is_some());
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
            if function
                .debug
                .source_module
                .as_ref()
                .is_some_and(|origin| visible_module(origin).is_none())
            {
                return Err(error(&module.identity, ProgramErrorKind::InvalidGraph));
            }
        }
        for import in &module.native_targets {
            cancel.check().map_err(|_| cancelled(&module.identity))?;
            demands.native(import).map_err(invalid_construction)?;
        }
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
                if !accepts_parent(source, target) {
                    cancel
                        .check()
                        .map_err(|_| error(&module.identity, ProgramErrorKind::Cancelled))?;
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
                let valid = interface_views
                    .get(&contract.interface)
                    .and_then(|view| view.slots.get(contract.method_slot as usize))
                    .is_some_and(|signature| {
                        let [receiver, operands @ ..] = args.as_slice() else {
                            return false;
                        };
                        let Some(MirTy::Value(actual)) = caller.temp_type(receiver.temp) else {
                            return false;
                        };
                        let TyKind::Trait(source) = actual.kind() else {
                            return false;
                        };
                        accepts_parent(source, &contract.interface)
                            && operands.len() == signature.params.len()
                            && operands.iter().zip(&signature.params).all(|(arg, param)| {
                                caller.temp_type(arg.temp) == Some(MirTy::Value(param))
                            })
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
                        operations,
                        constructions,
                        ..
                    },
            } = instruction
            {
                demands
                    .declared(
                        &InterfaceTableApplication {
                            key: implementation.clone(),
                            arguments: arguments.clone(),
                        },
                        operations,
                        constructions,
                        cancel,
                    )
                    .map_err(invalid_construction)?;
                let table = visible_module(implementation.module())
                    .and_then(|_| tables.get(implementation));
                let valid = table.is_some_and(|table| {
                    let (Some(MirTy::Value(view)), Some(MirTy::Value(receiver))) =
                        (caller.temp_type(dst.temp), caller.temp_type(value.temp))
                    else {
                        return false;
                    };
                    construction::matches_operands(table, arguments, receiver, view, cancel)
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
            let direct;
            let key = match instruction {
                Instruction::Call {
                    callee: CallTarget::Native(import),
                    ..
                } => {
                    demands.native(import).map_err(invalid_construction)?;
                    continue;
                }
                Instruction::MakeSourceFunction { target, .. } => target.as_ref(),
                Instruction::Call {
                    callee: CallTarget::SourceFunction(contract),
                    ..
                } => {
                    direct = ConcreteFunctionIdentity {
                        generated: None,
                        declaration: contract.declaration.clone(),
                        arguments: contract.arguments.clone(),
                    };
                    &direct
                }
                _ => continue,
            };
            let target = bindings
                .get(key)
                .filter(|target| target.module != index && dependencies.contains(target.module))
                .ok_or_else(|| {
                    error(
                        &module.identity,
                        ProgramErrorKind::UnresolvedFunction(key.declaration.clone()),
                    )
                })?;
            let function = &modules[target.module].functions[target.function.index()];
            if function.effects.may_suspend || !linked_application(caller, instruction, function) {
                return Err(error(
                    &module.identity,
                    ProgramErrorKind::FunctionContract(key.declaration.clone()),
                ));
            }
        }
        origins::validate(
            &module.abi.function_origins,
            &module.identity,
            cancel,
            module
                .functions
                .iter()
                .map(|function| (&function.instance, &function.semantic)),
            |id| owner(id).and_then(|_| named.get(id).copied()),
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
        if !native::validate(
            module,
            visible_module,
            || dependencies.modules(),
            |instance| {
                let target = bindings.get(instance)?;
                dependencies
                    .contains(target.module)
                    .then(|| &modules[target.module].functions[target.function.index()])
            },
            cancel,
        )
        .map_err(|cause| {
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
        inventory
            .validate_scoped_evidence(evidence, visible, cancel)
            .map_err(|cause| evidence_error(&module.identity, cause))?;
    }
    drop(tables);
    drop(named);
    cancel
        .check()
        .map_err(|_| error(&root, ProgramErrorKind::Cancelled))?;
    // Every retained application was instantiated against its visible table above.
    // The provider itself must retain each demanded application.
    for demand in demands.instances() {
        cancel.check().map_err(|_| cancelled(&root))?;
        if !retained.contains(demand) {
            return Err(error(&root, ProgramErrorKind::InvalidGraph));
        }
    }
    exports
        .validate(
            &root,
            cancel,
            |id, entry| {
                if let (Some(kind @ (DefinitionKind::Const | DefinitionKind::Static)), Some(name)) =
                    (id.kind(), id.name())
                {
                    return !entry && public_data.contains(&(id.module(), kind, name));
                }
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
                let public = id
                    .name()
                    .and_then(|name| public_functions[binding.module].get(name).copied());
                if entry {
                    function.params.is_empty()
                        && entry_function_matches(
                            id,
                            public,
                            &owner.abi.native_declarations,
                            &function.semantic,
                        )
                } else {
                    public_function_matches(id, &owner.identity, public, &function.semantic)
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
    inventory
        .validate_unscoped_evidence(&update_evidence, cancel)
        .map_err(|cause| evidence_error(&root, cause))?;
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
    if let Some(listings) = listings {
        updates::verify(&module_refs, &update_evidence, &listings, cancel)
            .map_err(|cause| error(&root, update_error(cause)))?;
    }
    Ok(VerifiedMirProgram {
        contents: MirChanges {
            overflow,
            root,
            modules,
            bindings,
            interface_views,
            exports,
            update_evidence,
        },
    })
}

fn linked_application(
    caller: &MirFunction,
    instruction: &Instruction,
    function: &MirFunction,
) -> bool {
    let Some(result) = &function.semantic.result else {
        return false;
    };
    match instruction {
        Instruction::MakeSourceFunction { dst, .. } => {
            let Some(MirTy::Value(ty)) = caller.temp_type(dst.temp) else {
                return false;
            };
            let TyKind::Function {
                params,
                result: output,
            } = ty.kind()
            else {
                return false;
            };
            output.as_ref() == result
                && params.len() == function.params.len()
                && params
                    .iter()
                    .zip(&function.params)
                    .all(|(ty, param)| function.local_type(param.local) == Some(MirTy::Value(ty)))
        }
        Instruction::Call {
            dst,
            callee: CallTarget::SourceFunction(contract),
            args,
        } => {
            function
                .params
                .iter()
                .map(|p| p.ty)
                .eq(contract.params.iter().copied())
                && function.return_type == contract.return_type
                && args.len() == function.params.len()
                && args.iter().zip(&function.params).all(|(arg, param)| {
                    caller.temp_type(arg.temp) == function.local_type(param.local)
                })
                && linked_result(caller, *dst, result)
        }
        _ => unreachable!("linked source application"),
    }
}

fn linked_result(caller: &MirFunction, dst: OperationResult, result: &Ty) -> bool {
    dst.representation() == semantic_representation(result)
        && dst
            .value()
            .is_none_or(|value| caller.temp_type(value.temp) == Some(MirTy::Value(result)))
}
