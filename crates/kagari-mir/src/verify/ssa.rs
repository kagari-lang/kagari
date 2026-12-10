use crate::{
    function::{MirFunction, MirTy},
    ids::{BlockId, TempId},
    instruction::{Constant, Instruction, MirValue, Terminator},
    verify::{
        Context, MirVerificationError, MirVerificationErrorKind as Error, analysis::Budget,
        operation,
    },
};
use kagari_exec::contracts::ContractError;
use kagari_types::ty::TyKind;

/// With one static definition per temp, forward definite initialization proves
/// dominance on reachable paths (and respects instruction order within a block).
/// Even dead blocks participate in the global definition and edge-shape checks.
pub(super) struct Definitions<'a> {
    slots: Vec<Definition>,
    tuple_reads: Vec<(Context<'a>, MirValue, MirValue, MirValue)>,
}

#[derive(Clone, Copy)]
enum Definition {
    Missing,
    Value,
    Index(usize),
    Alias(TempId),
}

pub(super) type TupleFields = Vec<(BlockId, usize, usize)>;

impl<'a> Definitions<'a> {
    pub(super) fn new(
        function: &MirFunction,
        context: Context<'_>,
        budget: &mut Budget,
    ) -> Result<Self, MirVerificationError> {
        budget.scratch(function.temps.len(), context)?;
        budget.work(function.temps.len(), context)?;
        Ok(Self {
            slots: vec![Definition::Missing; function.temps.len()],
            tuple_reads: Vec::new(),
        })
    }

    fn record(
        &mut self,
        value: MirValue,
        definition: Definition,
        context: Context<'_>,
    ) -> Result<(), MirVerificationError> {
        let slot = &mut self.slots[value.temp.index()];
        if !matches!(slot, Definition::Missing) {
            return Err(context.error(Error::DuplicateTempDefinition(value.temp)));
        }
        *slot = definition;
        Ok(())
    }

    pub(super) fn instruction(
        &mut self,
        function: &MirFunction,
        instruction: &Instruction,
        dst: MirValue,
        context: Context<'a>,
        budget: &mut Budget,
    ) -> Result<(), MirVerificationError> {
        if let Instruction::Move { src, .. } = instruction {
            return self.record(dst, Definition::Alias(src.temp), context);
        }
        let index = match instruction {
            Instruction::LoadConst {
                constant: Constant::I32(value),
                ..
            } => usize::try_from(*value).ok(),
            Instruction::LoadConst {
                constant: Constant::I64(value),
                ..
            } => usize::try_from(*value).ok(),
            Instruction::LoadConst {
                constant: Constant::U64(value),
                ..
            } => usize::try_from(*value).ok(),
            Instruction::ReadAggregateIndex { base, index, .. } if matches!(function.temp_type(base.temp), Some(MirTy::Value(ty)) if matches!(ty.kind(), TyKind::Tuple(_))) =>
            {
                budget.scratch(self.tuple_reads.len() + 1, context)?;
                self.tuple_reads.push((context, *base, *index, dst));
                None
            }
            _ => None,
        };
        self.record(
            dst,
            index.map_or(Definition::Value, Definition::Index),
            context,
        )
    }

    pub(super) fn verify_tuple_reads(
        &self,
        function: &MirFunction,
        context: Context<'_>,
        budget: &mut Budget,
    ) -> Result<TupleFields, MirVerificationError> {
        budget.scratch(
            self.tuple_reads
                .len()
                .saturating_mul(size_of::<(BlockId, usize, usize)>()),
            context,
        )?;
        let mut fields = Vec::with_capacity(self.tuple_reads.len());
        for &(context, base, index, dst) in &self.tuple_reads {
            budget.work(1, context)?;
            let Some(MirTy::Value(base_ty)) = function.temp_type(base.temp) else {
                unreachable!("checked tuple receiver");
            };
            let TyKind::Tuple(items) = base_ty.kind() else {
                unreachable!("checked tuple receiver");
            };
            let mut index = index.temp;
            let position = loop {
                budget.work(1, context)?;
                match self.slots[index.index()] {
                    Definition::Index(position) => break position,
                    Definition::Alias(src) => index = src,
                    _ => {
                        return Err(operation::invalid_type(
                            context,
                            "tuple index must be a constant",
                        ));
                    }
                }
            };
            let item = items
                .get(position)
                .ok_or_else(|| operation::invalid_type(context, "tuple index out of bounds"))?;
            operation::expect_value(function, dst, item, "tuple indexed value", context)?;
            fields.push((
                context.block.unwrap(),
                context.instruction.unwrap(),
                position,
            ));
        }
        Ok(fields)
    }

    pub(super) fn parameters(
        &mut self,
        function: &MirFunction,
        parameters: &[MirValue],
        context: Context<'_>,
        budget: &mut Budget,
    ) -> Result<(), MirVerificationError> {
        for &parameter in parameters {
            budget.work(1, context)?;
            context.value(function, parameter)?;
            if function.temp_type(parameter.temp).is_none() {
                return Err(context.error(Error::InvalidBlockParameters));
            }
            self.record(parameter, Definition::Value, context)?;
        }
        Ok(())
    }
}

pub(super) fn verify_edges(
    function: &MirFunction,
    terminator: &Terminator,
    arguments: &[Vec<MirValue>; 2],
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<(), MirVerificationError> {
    let successors = terminator.successors();

    for (ordinal, arguments) in arguments.iter().enumerate() {
        let parameters = if let Some(&target) = successors.get(ordinal) {
            &function
                .blocks
                .get(target.index())
                .ok_or_else(|| context.error(Error::InvalidBlock(target)))?
                .parameters[..]
        } else {
            &[]
        };
        if parameters.len() != arguments.len() {
            return Err(context.error(Error::EdgeArity {
                expected: parameters.len(),
                found: arguments.len(),
            }));
        }
        for (&argument, &parameter) in arguments.iter().zip(parameters) {
            budget.work(1, context)?;
            context.value(function, argument)?;
            context.expect(argument.ty, parameter.ty, "edge argument")?;
            let expected = function.temp_type(parameter.temp);
            if expected.is_none() || function.temp_type(argument.temp) != expected {
                return Err(
                    context.error(Error::Contract(ContractError::InvalidOperation {
                        reason: "edge argument semantic type does not match block parameter",
                    })),
                );
            }
        }
    }
    Ok(())
}
