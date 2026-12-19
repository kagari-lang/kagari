//! Complete normalized MIR instructions, not a digest or an edge-only summary.
mod frame;
mod instruction;
mod operands;

use crate::{
    function::{MirFunction, MirModule},
    ids::{InstanceId, ModuleSlotId},
    instruction::{CallTarget, Instruction, RuntimeHelper},
    program::updates::{
        call, canonical::instruction::InstructionRecord, context::Context, edges::requirement,
    },
};
use bincode::{serialize, serialized_size};
use kagari_base::identity::{
    references::{DefinitionReferenceError, DefinitionReferences},
    wire::{PortableDefinitionError, PortableDefinitionTable},
};
use kagari_exec::{
    exec_types::GeneratedEntry,
    updates::{
        BodyClassification, BodyRecord, BodyRequirement, CallRequirement, CanonicalInstruction,
        CanonicalOperand,
        limits::{Budget, UpdateError},
    },
};
use kagari_types::{callable::Signature, ty::Ty};
use serde::Serialize;
use std::collections::HashSet;

fn reference_error(error: UpdateError) -> DefinitionReferenceError {
    match error {
        UpdateError::Cancelled => DefinitionReferenceError::Cancelled,
        UpdateError::LimitExceeded => DefinitionReferenceError::LimitExceeded,
        UpdateError::Identity(error) => error,
        _ => DefinitionReferenceError::InvalidContract,
    }
}

fn definition_table_error(error: PortableDefinitionError) -> DefinitionReferenceError {
    match error {
        PortableDefinitionError::RecordLimit | PortableDefinitionError::InvalidIdentity(_) => {
            DefinitionReferenceError::LimitExceeded
        }
        PortableDefinitionError::InvalidRecord | PortableDefinitionError::InvalidReference => {
            DefinitionReferenceError::InvalidContract
        }
    }
}

const FORMAT: u32 = 0x4d495201;

pub(super) fn extract(
    context: &Context<'_>,
    module: &MirModule,
    function: &MirFunction,
    classification: BodyClassification,
    previous: Option<&BodyRecord>,
    budget: &mut Budget<'_>,
) -> Result<BodyRecord, UpdateError> {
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
            calls: previous.map_or_else(Vec::new, |body| body.requirement.calls.clone()),
        },
        classification,
        signature,
        captures,
        initializer_code: None,
        actual_format: FORMAT,
        actual_instructions: vec![],
    };
    frame::encode(function, &mut body.actual_instructions, budget)?;
    for (block_index, block) in function.blocks.iter().enumerate() {
        budget.visit()?;
        let mut operands = vec![CanonicalOperand::Block(block_index as u32)];
        if !block.parameters.is_empty() {
            operands.push(bytes(&block.parameters, budget)?);
        }
        body.actual_instructions.push(CanonicalInstruction {
            opcode: 1,
            operands,
        });
        for instruction in &block.instructions {
            let record = canonical_instruction(
                context,
                module,
                function,
                instruction,
                &mut body.requirement.calls,
                budget,
            )?;
            body.actual_instructions.push(record);
        }
        let mut operands = vec![bytes(
            block
                .terminator
                .as_ref()
                .ok_or(UpdateError::InvalidEvidence)?,
            budget,
        )?];
        if block
            .edge_arguments
            .iter()
            .any(|arguments| !arguments.is_empty())
        {
            operands.push(bytes(&block.edge_arguments, budget)?);
        }
        body.actual_instructions.push(CanonicalInstruction {
            opcode: 3,
            operands,
        });
    }
    Ok(body)
}

fn canonical_instruction(
    context: &Context<'_>,
    module: &MirModule,
    function: &MirFunction,
    instruction: &Instruction,
    calls: &mut Vec<CallRequirement>,
    budget: &mut Budget<'_>,
) -> Result<CanonicalInstruction, UpdateError> {
    let cancel = context.cancel;
    budget.visit()?;
    let mut operands = Vec::new();
    let required = requirement(
        &module.identity,
        instruction,
        function,
        &module.functions,
        |body| context.is_named(body),
    )?;
    let construction = matches!(instruction, Instruction::MakeInterface { .. });
    if construction && !matches!(required, Some(CallRequirement::Construction(_))) {
        return Err(UpdateError::InvalidEvidence);
    }
    if let Some(required) = required {
        operands.push(call(calls, required, budget)?);
    }
    // MakeInterface already has a typed Construction witness at the
    // call index. Encoding its target again in an opaque byte operand
    // duplicates the entire recursive proof and loses its typed limits.
    let mut references = HashSet::new();
    let mut normalized;
    let record = if construction {
        instruction
    } else {
        normalized = instruction.clone();
        normalize_operands(&mut normalized, module, &mut operands)?;
        normalized.visit_definition_ids(
            &mut |id| {
                budget.visit().map_err(reference_error)?;
                references.insert(id.clone());
                Ok(())
            },
            cancel,
        )?;
        &normalized
    };
    let encoding = PortableDefinitionTable::encode(&references).map_err(definition_table_error)?;
    let mut references = references
        .into_iter()
        .map(|id| {
            Ok((
                encoding
                    .reference(&id)
                    .map_err(definition_table_error)?
                    .index(),
                id,
            ))
        })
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
        &InstructionRecord::encode(record, &encoding, cancel)?,
        budget,
    )?);
    Ok(CanonicalInstruction {
        opcode: 2,
        operands,
    })
}

fn normalize_operands(
    instruction: &mut Instruction,
    module: &MirModule,
    operands: &mut Vec<CanonicalOperand>,
) -> Result<(), UpdateError> {
    match instruction {
        Instruction::Call { callee, .. } => match callee {
            CallTarget::Function(target) => *target = InstanceId::new(0),
            CallTarget::InterfaceMethod(_)
            | CallTarget::Native(_)
            | CallTarget::SourceFunction(_) => {
                *callee = CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall);
            }
            _ => {}
        },
        Instruction::MakeClosure {
            function: target, ..
        }
        | Instruction::MakeFuture {
            function: target, ..
        } => *target = InstanceId::new(0),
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
        _ => {}
    }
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
