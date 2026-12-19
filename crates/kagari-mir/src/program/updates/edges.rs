//! Executable edges shared by incremental planning and canonical evidence extraction.

use crate::{
    function::MirFunction,
    instruction::{CallTarget, ConstructionTarget, Instruction},
    program::updates::CallDirectory,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    call_contracts::construction::evidence::{
        ConstructionRequirement, ConstructionSelection, ConstructionWitness,
    },
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    updates::{BodyRequirement, CallRequirement, NativeWitness, UnknownReason, UpdateError},
};
use kagari_types::ty::{Ty, TyKind};

/// Summarize a newly lowered body without encoding its instructions. Local targets
/// index the ordinary body list; bridge wrappers are appended only after planning.
/// `named` classifies the target at the given ordinary function index.
pub fn summarize_demands(
    importer: &ModuleIdentity,
    function: &MirFunction,
    functions: &[MirFunction],
    named: impl Fn(usize) -> bool,
    cancel: &CancellationToken,
) -> Result<BodyRequirement, UpdateError> {
    let mut calls = CallDirectory::default();
    collect_calls(importer, function, functions, named, cancel, &mut calls)?;
    Ok(BodyRequirement {
        origin: function.instance.clone(),
        calls: calls.into_calls(),
    })
}

pub(super) fn collect_calls(
    importer: &ModuleIdentity,
    function: &MirFunction,
    functions: &[MirFunction],
    named: impl Fn(usize) -> bool,
    cancel: &CancellationToken,
    calls: &mut CallDirectory,
) -> Result<(), UpdateError> {
    for block in &function.blocks {
        cancel.check()?;
        for instruction in &block.instructions {
            cancel.check()?;
            if let Some(requirement) =
                requirement(importer, instruction, function, functions, &named)?
            {
                calls.insert(requirement)?;
            }
        }
    }
    Ok(())
}

pub(super) fn requirement(
    importer: &ModuleIdentity,
    instruction: &Instruction,
    function: &MirFunction,
    functions: &[MirFunction],
    named: impl Fn(usize) -> bool,
) -> Result<Option<CallRequirement>, UpdateError> {
    let requirement = match instruction {
        Instruction::Call { callee, .. } => match callee {
            CallTarget::Function(target) => {
                let index = target.index();
                let target = functions.get(index).ok_or(UpdateError::InvalidEvidence)?;
                body_call(&target.instance, named(index))
            }
            CallTarget::SourceFunction(contract) => {
                CallRequirement::Direct(ConcreteFunctionIdentity {
                    generated: None,
                    declaration: contract.declaration.clone(),
                    arguments: contract.arguments.clone(),
                })
            }
            CallTarget::InterfaceMethod(contract) => CallRequirement::Interface(contract.clone()),
            CallTarget::Native(import) => CallRequirement::Native(Box::new(NativeWitness::new(
                importer,
                import.as_ref().clone(),
            ))),
            CallTarget::Value(_) | CallTarget::Closure { .. } => {
                CallRequirement::Unknown(UnknownReason::FunctionValue)
            }
            CallTarget::RuntimeHelper(_) | CallTarget::RuntimePrimitive(_) => {
                CallRequirement::Unknown(UnknownReason::NativeReentry)
            }
        },
        Instruction::MakeSourceFunction { target, .. } => {
            CallRequirement::Direct((**target).clone())
        }
        Instruction::MakeClosure {
            function: target, ..
        }
        | Instruction::MakeFuture {
            function: target, ..
        } => {
            let index = target.index();
            let target = functions.get(index).ok_or(UpdateError::InvalidEvidence)?;
            if matches!(instruction, Instruction::MakeClosure { .. }) {
                body_call(&target.instance, named(index))
            } else {
                CallRequirement::RetainedBody(target.instance.clone())
            }
        }
        Instruction::HostGetField { .. } | Instruction::HostSetField { .. } => {
            CallRequirement::Unknown(UnknownReason::NativeReentry)
        }
        Instruction::MakeInterface {
            dst,
            value,
            target:
                ConstructionTarget::Declared {
                    implementation,
                    arguments,
                    operations,
                    constructions,
                },
        } => {
            let receiver = function
                .semantic
                .registers
                .get(&value.temp.index())
                .ok_or(UpdateError::InvalidEvidence)?;
            let Some(TyKind::Trait(interface)) = function
                .semantic
                .registers
                .get(&dst.temp.index())
                .map(Ty::kind)
            else {
                return Err(UpdateError::InvalidEvidence);
            };
            CallRequirement::Construction(Box::new(ConstructionWitness {
                requirement: ConstructionRequirement {
                    receiver: receiver.clone(),
                    interface: interface.clone(),
                },
                selection: ConstructionSelection::Declared {
                    implementation: InterfaceTableApplication {
                        key: implementation.clone(),
                        arguments: arguments.clone(),
                    },
                    operations: operations.clone(),
                    constructions: constructions.clone(),
                },
            }))
        }
        Instruction::MakeStruct { structure, .. } => {
            CallRequirement::Layout(Ty::structure(structure.clone()))
        }
        Instruction::MakeEnum { enumeration, .. }
        | Instruction::TestEnumVariant { enumeration, .. }
        | Instruction::ReadEnumPayload { enumeration, .. } => {
            CallRequirement::Layout(Ty::enumeration(enumeration.clone()))
        }
        Instruction::ReadAggregateField { field, .. }
        | Instruction::WriteAggregateField { field, .. } => {
            CallRequirement::Layout(Ty::structure(field.owner.clone()))
        }
        _ => return Ok(None),
    };
    Ok(Some(requirement))
}

fn body_call(body: &ConcreteFunctionIdentity, named: bool) -> CallRequirement {
    if let Some(declaration) = body.named_declaration().filter(|_| named) {
        CallRequirement::Direct(ConcreteFunctionIdentity {
            generated: None,
            declaration: declaration.clone(),
            arguments: body.arguments.clone(),
        })
    } else {
        CallRequirement::RetainedBody(body.clone())
    }
}
