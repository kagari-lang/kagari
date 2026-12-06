//! Executable interface slots use checked declaration applications, without bodies
//! or per-library method selection for registered native entries.
use crate::bytecode::BytecodeLoweringError;
use kagari_base::identity::{
    DefinitionKind, definition::DefinitionId, definition::DefinitionSegment,
};
use kagari_bytecode::{
    instruction::NativeImportId,
    module::{CallableTarget, InterfaceMethodSlot, InterfaceTableRecord},
};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication, PublicItem, bridges::InterfaceTableKey,
    },
    ids::FunctionRef,
    native_import::NativeImport,
};
use kagari_mir::instruction::ConstructionTarget as MirConstruction;
use kagari_mir::{
    instruction::Instruction, program::VerifiedMirProgram, verify::VerifiedMirModule,
};
use kagari_types::ty::{GenericParam, Ty, TyKind};
use std::slice;

pub(super) fn interface_instances(
    ir: &VerifiedMirModule,
    program: Option<&VerifiedMirProgram>,
) -> Vec<InterfaceTableApplication> {
    let mut instances = ir
        .abi
        .public_items
        .iter()
        .filter_map(|item| {
            let PublicItem::InterfaceTable(table) = item else {
                return None;
            };
            Some(InterfaceTableApplication {
                key: table.key.clone(),
                arguments: vec![],
            })
        })
        .collect::<Vec<_>>();
    let owners = program
        .map(VerifiedMirProgram::modules)
        .unwrap_or(slice::from_ref(ir));
    let allocations = owners
        .iter()
        .flat_map(|owner| &owner.functions)
        .flat_map(|function| &function.blocks)
        .flat_map(|block| &block.instructions)
        .filter_map(|instruction| match instruction {
            Instruction::MakeInterface {
                target:
                    MirConstruction::Declared {
                        implementation,
                        arguments,
                        ..
                    },
                ..
            } => Some(InterfaceTableApplication {
                key: implementation.clone(),
                arguments: arguments.clone(),
            }),
            _ => None,
        });
    let demands = owners
        .iter()
        .flat_map(|owner| owner.interface_instances.iter().cloned());
    for mut instance in allocations.chain(demands) {
        if instance.key.module() != &ir.identity {
            continue;
        }
        instance.arguments = table_arguments(ir, &instance.key, &instance.arguments);
        if !instances.contains(&instance) {
            instances.push(instance);
        }
    }
    instances
}

pub(super) fn table_arguments(
    ir: &VerifiedMirModule,
    key: &InterfaceTableKey,
    arguments: &[Ty],
) -> Vec<Ty> {
    if arguments.iter().all(Ty::is_concrete) {
        return arguments.to_vec();
    }
    ir.abi
        .public_items
        .iter()
        .find_map(|item| match item {
            PublicItem::InterfaceTable(table) if table.key == *key => {
                Some(table.generic_params.iter().map(|p| p.as_type()).collect())
            }
            _ => None,
        })
        .expect("verified interface template")
}

pub(super) fn collect_interface_tables(
    ir: &VerifiedMirModule,
    program: Option<&VerifiedMirProgram>,
    imports: &mut Vec<NativeImport>,
) -> Result<Vec<InterfaceTableRecord>, BytecodeLoweringError> {
    interface_instances(ir, program)
        .into_iter()
        .map(|instance| {
            let abi = ir
                .abi
                .public_items
                .iter()
                .find_map(|item| match item {
                    PublicItem::InterfaceTable(table) if table.key == instance.key => {
                        Some(table.as_ref())
                    }
                    _ => None,
                })
                .expect("verified interface template");
            let TyKind::Trait(interface) = abi.trait_type.kind() else {
                unreachable!("verified interface type");
            };
            let mut methods = vec![];
            let shared_receiver = instance.arguments.iter().any(|ty| !ty.is_concrete())
                || abi.key.is_bridge() && !abi.generic_params.is_empty();
            for method in &abi.methods {
                let signature = &method.signature;
                if instance.arguments.is_empty() && !abi.generic_params.is_empty() {
                    continue;
                }
                let conditional =
                    matches!(method.implementation, CallableImplementation::Native(_))
                        && signature.bounds.iter().any(|bound| {
                            bound.constraints.iter().any(|constraint| {
                                !abi.bounds.iter().any(|assumed| {
                                    assumed.ty == bound.ty
                                        && assumed.constraints.contains(constraint)
                                })
                            })
                        });
                let shared_receiver =
                    shared_receiver || (conditional && !abi.generic_params.is_empty());
                let segment = DefinitionSegment {
                    kind: DefinitionKind::Method,
                    name: &signature.name,
                    occurrence: 0,
                };
                let member = child(&interface.declaration, segment)?;
                let declaration = abi
                    .key
                    .authored()
                    .map(|id| child(id, segment))
                    .transpose()?;
                let entry_arguments: Vec<_> = if shared_receiver {
                    instance
                        .arguments
                        .iter()
                        .cloned()
                        .chain(signature.generic_params.iter().map(|p| p.as_type()))
                        .collect()
                } else {
                    signature
                        .generic_params
                        .iter()
                        .map(|p| p.as_type())
                        .collect()
                };
                if matches!(method.implementation, CallableImplementation::Native(_)) {
                    if !signature.generic_params.is_empty()
                        && signature
                            .params
                            .first()
                            .is_none_or(|parameter| parameter.name != "self")
                    {
                        continue;
                    }
                    let declaration =
                        declaration.ok_or(BytecodeLoweringError::InvalidNativeInterface)?;
                    let target = ConcreteFunctionIdentity {
                        generated: None,
                        arguments: if shared_receiver {
                            entry_arguments
                                .iter()
                                .enumerate()
                                .map(|(position, _)| {
                                    GenericParam {
                                        owner: (&declaration).into(),
                                        position,
                                    }
                                    .as_type()
                                })
                                .collect()
                        } else {
                            instance
                                .arguments
                                .iter()
                                .cloned()
                                .chain(
                                    signature
                                        .generic_params
                                        .iter()
                                        .map(|parameter| parameter.as_type()),
                                )
                                .collect()
                        },
                        declaration,
                    };
                    let contract = ir
                        .native_targets
                        .iter()
                        .find(|contract| contract.instance == target)
                        .cloned()
                        .ok_or(BytecodeLoweringError::InvalidNativeInterface)?;
                    let index = imports
                        .iter()
                        .position(|existing| *existing == contract)
                        .unwrap_or_else(|| {
                            let index = imports.len();
                            imports.push(contract);
                            index
                        });
                    methods.push(InterfaceMethodSlot {
                        method: member,
                        target: CallableTarget::Native(NativeImportId::new(index)),
                        arguments: entry_arguments,
                    });
                } else {
                    let identity = if let Some(declaration) = declaration {
                        ConcreteFunctionIdentity {
                            generated: None,
                            declaration,
                            arguments: if shared_receiver {
                                vec![]
                            } else {
                                instance.arguments.clone()
                            },
                        }
                    } else {
                        abi.key
                            .wrapper(&member)
                            .ok_or(BytecodeLoweringError::InvalidNativeInterface)?
                    };
                    for function in &ir.functions {
                        if function.instance == identity {
                            methods.push(InterfaceMethodSlot {
                                method: member.clone(),
                                target: CallableTarget::Script(FunctionRef::new(
                                    function.id.index(),
                                )),
                                arguments: entry_arguments.clone(),
                            });
                        }
                    }
                }
            }
            Ok(InterfaceTableRecord {
                parents: vec![],
                view: None,
                key: instance.key,
                arguments: instance.arguments,
                methods,
            })
        })
        .collect()
}

fn child(
    owner: &DefinitionId,
    segment: DefinitionSegment<'_>,
) -> Result<DefinitionId, BytecodeLoweringError> {
    owner
        .child(segment.kind, segment.name, segment.occurrence)
        .map_err(|_| BytecodeLoweringError::InvalidNativeInterface)
}
