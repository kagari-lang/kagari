//! Complete normalized MIR instructions, not a digest or an edge-only summary.
use crate::codec::wire::wire_error;
use crate::{
    codec::wire::instruction::InstructionRecord,
    function::{MirFunction, MirModule},
    ids::{InstanceId, ModuleSlotId},
    instruction::{CallTarget, ConstructionTarget, Instruction, RuntimeHelper},
    program::updates::{call, context::Context, reference_error},
};
use bincode::{serialize, serialized_size};
use kagari_base::identity::{references::DefinitionReferences, wire::PortableDefinitionTable};
use kagari_exec::{
    call_contracts::construction::evidence::{
        ConstructionRequirement, ConstructionSelection, ConstructionWitness,
    },
    exec_types::{ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication},
    updates::{
        BodyApplication, BodyClassification, BodyRecord, BodyRequirement, CallRequirement,
        CanonicalInstruction, CanonicalOperand, UnknownReason,
        limits::{Budget, UpdateError},
    },
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, TyKind},
};
use serde::Serialize;
use std::collections::HashSet;

const FORMAT: u32 = 0x4d495201;

pub(super) fn extract(
    context: &Context<'_>,
    module: &MirModule,
    function: &MirFunction,
    classification: BodyClassification,
    previous: Option<&BodyRecord>,
    budget: &mut Budget<'_>,
) -> Result<BodyRecord, UpdateError> {
    let cancel = context.cancel;
    budget.records(1)?;
    let signature = Signature {
        params: (0..function.params.len())
            .map(|index| {
                function
                    .semantic
                    .params
                    .get(&index)
                    .cloned()
                    .ok_or(UpdateError::InvalidEvidence)
            })
            .collect::<Result<_, _>>()?,
        result: function
            .semantic
            .result
            .clone()
            .ok_or(UpdateError::InvalidEvidence)?,
    };
    let captures = classification_contract(context, module, function, &classification, budget)?;
    let mut body = BodyRecord {
        requirement: BodyRequirement {
            origin: function.instance.clone(),
            generic: function.semantic.generic.clone(),
            calls: previous.map_or_else(Vec::new, |body| body.requirement.calls.clone()),
        },
        classification,
        signature,
        captures,
        format: FORMAT,
        instructions: vec![],
        actual_format: FORMAT,
        actual_instructions: vec![],
    };
    let mut header = vec![CanonicalOperand::Block(function.entry.index() as u32)];
    header.push(bytes(
        &(
            function
                .params
                .iter()
                .map(|p| (p.ty, p.local))
                .collect::<Vec<_>>(),
            function.return_type,
            function.locals.iter().map(|l| l.ty).collect::<Vec<_>>(),
            function.temps.iter().map(|t| t.ty).collect::<Vec<_>>(),
        ),
        budget,
    )?);
    for map in [
        &function.semantic.params,
        &function.semantic.locals,
        &function.semantic.registers,
    ] {
        header.push(CanonicalOperand::Unsigned(map.len() as u64));
        for (index, ty) in map {
            budget.visit()?;
            header.extend([
                CanonicalOperand::Local(*index as u32),
                CanonicalOperand::Type(ty.clone()),
            ]);
        }
    }
    body.actual_instructions.push(CanonicalInstruction {
        opcode: 0,
        operands: header,
    });
    for (block_index, block) in function.blocks.iter().enumerate() {
        budget.visit()?;
        body.actual_instructions.push(CanonicalInstruction {
            opcode: 1,
            operands: vec![CanonicalOperand::Block(block_index as u32)],
        });
        for instruction in &block.instructions {
            budget.visit()?;
            let mut normalized = instruction.clone();
            let mut operands = Vec::new();
            match &mut normalized {
                Instruction::Call { callee, .. } => {
                    let requirement = match callee {
                        CallTarget::Function(target) => {
                            let target = module
                                .functions
                                .get(target.index())
                                .ok_or(UpdateError::InvalidEvidence)?;
                            let requirement = function_call(context, target);
                            *callee = CallTarget::Function(InstanceId::new(0));
                            Some(requirement)
                        }
                        CallTarget::SourceFunction(contract) => {
                            Some(CallRequirement::Direct(ConcreteFunctionIdentity {
                                generated: None,
                                declaration: contract.declaration.clone(),
                                arguments: contract.arguments.clone(),
                            }))
                        }
                        CallTarget::Shared(contract) => {
                            Some(CallRequirement::Shared(contract.clone()))
                        }
                        CallTarget::InterfaceMethod(contract) => {
                            Some(CallRequirement::Interface(contract.clone()))
                        }
                        CallTarget::Native(import) => Some(CallRequirement::Native(import.clone())),
                        CallTarget::Value(_) | CallTarget::Closure { .. } => {
                            Some(CallRequirement::Unknown(UnknownReason::FunctionValue))
                        }
                        CallTarget::RuntimeHelper(_) => {
                            Some(CallRequirement::Unknown(UnknownReason::NativeReentry))
                        }
                        CallTarget::RuntimePrimitive(_) => {
                            Some(CallRequirement::Unknown(UnknownReason::NativeReentry))
                        }
                    };
                    if let Some(requirement) = requirement {
                        add_call(&mut body, &mut operands, requirement, budget)?;
                    }
                    // The checked call operand owns the full semantic contract. The
                    // byte record retains dynamic registers and physical signatures.
                    if matches!(
                        callee,
                        CallTarget::Shared(_)
                            | CallTarget::InterfaceMethod(_)
                            | CallTarget::Native(_)
                            | CallTarget::SourceFunction(_)
                    ) {
                        *callee = CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall);
                    }
                }
                Instruction::MakeClosure {
                    function: target, ..
                }
                | Instruction::MakeFuture {
                    function: target, ..
                } => {
                    let target_function = module
                        .functions
                        .get(target.index())
                        .ok_or(UpdateError::InvalidEvidence)?;
                    let requirement = if matches!(instruction, Instruction::MakeClosure { .. })
                        && let Some(application) =
                            context.named_application(&target_function.instance)
                    {
                        CallRequirement::Direct(application)
                    } else {
                        CallRequirement::RetainedBody(BodyApplication {
                            body: target_function.instance.clone(),
                            arguments: target_function
                                .semantic
                                .generic
                                .as_ref()
                                .map_or_else(Vec::new, |body| {
                                    body.parameters.iter().map(|p| p.as_type()).collect()
                                }),
                        })
                    };
                    add_call(&mut body, &mut operands, requirement, budget)?;
                    *target = InstanceId::new(0);
                }
                Instruction::LoadModule { slot, .. } | Instruction::StoreModule { slot, .. } => {
                    let declaration = module
                        .module_slots
                        .get(slot.index())
                        .ok_or(UpdateError::InvalidEvidence)?
                        .contract
                        .declaration
                        .clone();
                    operands.push(CanonicalOperand::Declaration(declaration));
                    *slot = ModuleSlotId::new(0);
                }
                Instruction::ReadPath { path, .. }
                | Instruction::SetPath { path, .. }
                | Instruction::ModifyPath { path, .. }
                | Instruction::MakePathView { path, .. } => {
                    if path.declaration.is_none() {
                        return Err(UpdateError::InvalidEvidence);
                    }
                    path.debug_name.clear();
                    add_call(
                        &mut body,
                        &mut operands,
                        CallRequirement::Unknown(UnknownReason::NativeReentry),
                        budget,
                    )?;
                }
                _ => {}
            }
            if let Instruction::MakeInterface { dst, value, target } = instruction {
                let witness = match target {
                    ConstructionTarget::Bound(requirement) => ConstructionWitness {
                        requirement: requirement.clone(),
                        selection: ConstructionSelection::Forward,
                    },
                    ConstructionTarget::Declared {
                        implementation,
                        arguments,
                        operations,
                        constructions,
                    } => {
                        let receiver = function
                            .semantic
                            .registers
                            .get(&value.temp.index())
                            .ok_or(UpdateError::InvalidEvidence)?;
                        let Some(TyKind::Trait(interface)) =
                            (function.semantic.registers.get(&dst.temp.index())).map(Ty::kind)
                        else {
                            return Err(UpdateError::InvalidEvidence);
                        };
                        ConstructionWitness {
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
                        }
                    }
                };
                add_call(
                    &mut body,
                    &mut operands,
                    CallRequirement::Construction(Box::new(witness)),
                    budget,
                )?;
            }
            let layout = match instruction {
                Instruction::MakeStruct { structure, .. } => Some(Ty::structure(structure.clone())),
                Instruction::MakeEnum { enumeration, .. }
                | Instruction::TestEnumVariant { enumeration, .. }
                | Instruction::ReadEnumPayload { enumeration, .. } => {
                    Some(Ty::enumeration(enumeration.clone()))
                }
                Instruction::ReadAggregateField { field, .. }
                | Instruction::WriteAggregateField { field, .. } => {
                    Some(Ty::structure(field.owner.clone()))
                }
                _ => None,
            };
            if let Some(layout) = layout {
                add_call(
                    &mut body,
                    &mut operands,
                    CallRequirement::Layout(layout),
                    budget,
                )?;
            }
            let mut references = HashSet::new();
            normalized.visit_definition_ids(
                &mut |id| {
                    budget.visit().map_err(reference_error)?;
                    references.insert(id.clone());
                    Ok(())
                },
                cancel,
            )?;
            let encoding = PortableDefinitionTable::encode(&references).map_err(wire_error)?;
            let mut references = references
                .into_iter()
                .map(|id| Ok((encoding.reference(&id).map_err(wire_error)?.index(), id)))
                .collect::<Result<Vec<_>, UpdateError>>()?;
            references.sort_by_key(|(index, _)| *index);
            operands.push(CanonicalOperand::Unsigned(references.len() as u64));
            for (index, id) in references {
                operands.extend([
                    CanonicalOperand::Unsigned(index as u64),
                    CanonicalOperand::Declaration(id),
                ]);
            }
            operands.push(bytes(
                &InstructionRecord::encode(&normalized, &encoding, cancel)?,
                budget,
            )?);
            body.actual_instructions.push(CanonicalInstruction {
                opcode: 2,
                operands,
            });
        }
        body.actual_instructions.push(CanonicalInstruction {
            opcode: 3,
            operands: vec![bytes(
                block
                    .terminator
                    .as_ref()
                    .ok_or(UpdateError::InvalidEvidence)?,
                budget,
            )?],
        });
    }
    body.instructions = body.actual_instructions.clone();
    Ok(body)
}

fn function_call(context: &Context<'_>, function: &MirFunction) -> CallRequirement {
    if let Some(application) = context.named_application(&function.instance) {
        CallRequirement::Direct(application)
    } else {
        CallRequirement::RetainedBody(BodyApplication {
            body: function.instance.clone(),
            arguments: function
                .semantic
                .generic
                .as_ref()
                .map_or_else(Vec::new, |body| {
                    body.parameters
                        .iter()
                        .map(|parameter| parameter.as_type())
                        .collect()
                }),
        })
    }
}

fn add_call(
    body: &mut BodyRecord,
    operands: &mut Vec<CanonicalOperand>,
    requirement: CallRequirement,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    operands.push(call(&mut body.requirement.calls, requirement, budget)?);
    Ok(())
}

fn classification_contract(
    context: &Context<'_>,
    module: &MirModule,
    function: &MirFunction,
    classification: &BodyClassification,
    budget: &mut Budget<'_>,
) -> Result<Vec<Ty>, UpdateError> {
    if !classification.matches_key(&function.instance) {
        return Err(UpdateError::InvalidEvidence);
    }

    let named = function
        .instance
        .named_declaration()
        .filter(|id| context.named.contains(*id));
    match (classification, named) {
        (BodyClassification::Named(id), Some(expected)) if id == expected => {}
        (BodyClassification::Named(_), _) | (_, Some(_)) => {
            return Err(UpdateError::InvalidEvidence);
        }
        _ => {}
    }

    // Creation instructions may be folded away, but their owner must still exist.
    if let Some(parent) = function.instance.enclosing() {
        budget.visit()?;
        if !context.bodies.contains(parent) {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    if let BodyClassification::StaticInitializer(id) = classification
        && !module.module_slots.iter().any(|slot| {
            slot.contract.supplier == module.identity
                && slot.contract.declaration == *id
                && slot.initializer == function.id
        })
    {
        return Err(UpdateError::InvalidEvidence);
    }
    if let BodyClassification::IntrinsicAdapter(identity) = classification
        && !context.bridges.contains(identity)
        && !(matches!(
            identity.generated.as_deref(),
            Some(GeneratedEntry::ProtocolHelper(_))
        ) && function.semantic.protocol_adapter_valid(Some(identity)))
    {
        return Err(UpdateError::InvalidEvidence);
    }
    let mut captures = None;
    for creation in context
        .creations
        .get(&function.instance)
        .into_iter()
        .flatten()
    {
        budget.visit()?;
        if !function
            .instance
            .matches_creation(Some(&creation.parent), creation.future)
            || matches!(classification, BodyClassification::Named(_))
                && !creation.captures.is_empty()
        {
            return Err(UpdateError::InvalidEvidence);
        }
        if captures
            .as_ref()
            .is_some_and(|previous| previous != &creation.captures)
        {
            return Err(UpdateError::InvalidEvidence);
        }
        captures = Some(creation.captures.clone());
    }
    if let Some(types) = &captures {
        for (index, ty) in types.iter().enumerate() {
            if function.semantic.params.get(&index) != Some(ty) {
                return Err(UpdateError::InvalidEvidence);
            }
        }
    }
    Ok(captures.unwrap_or_default())
}

fn bytes(value: &impl Serialize, budget: &mut Budget<'_>) -> Result<CanonicalOperand, UpdateError> {
    let size = serialized_size(value).map_err(|_| UpdateError::InvalidEvidence)?;
    budget.bytes(usize::try_from(size).map_err(|_| UpdateError::LimitExceeded)?)?;
    Ok(CanonicalOperand::Bytes(
        serialize(value).map_err(|_| UpdateError::InvalidEvidence)?,
    ))
}
