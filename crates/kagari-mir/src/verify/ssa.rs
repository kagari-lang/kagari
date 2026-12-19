use crate::{
    function::{MirFunction, MirTy},
    ids::{BlockId, TempId},
    instruction::{Instruction, MirValue, Terminator},
    verify::{
        Context, MirVerificationError, MirVerificationErrorKind as Error, analysis::try_capacity,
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
    Resolving(Option<TempId>),
}

fn tuple_index(
    slots: &mut [Definition],
    mut index: TempId,
    context: Context<'_>,
) -> Result<usize, MirVerificationError> {
    // Reverse the active path in place. Encountering a reversed
    // slot again is a cycle, never a constant endpoint.
    let mut path = None;
    let position = loop {
        context.check_cancel()?;
        match slots[index.index()] {
            Definition::Index(position) => break position,
            Definition::Alias(src) => {
                slots[index.index()] = Definition::Resolving(path);
                path = Some(index);
                index = src;
            }
            _ => {
                return Err(operation::invalid_type(
                    context,
                    "tuple index must be a constant",
                ));
            }
        }
    };
    while let Some(temp) = path {
        context.check_cancel()?;
        let Definition::Resolving(previous) = slots[temp.index()] else {
            unreachable!()
        };
        slots[temp.index()] = Definition::Index(position);
        path = previous;
    }
    Ok(position)
}

pub(super) type TupleFields = Vec<(BlockId, usize, usize)>;

impl<'a> Definitions<'a> {
    pub(super) fn new(
        function: &MirFunction,
        context: Context<'_>,
    ) -> Result<Self, MirVerificationError> {
        let mut slots = try_capacity(function.temps.len(), context)?;
        slots.resize(function.temps.len(), Definition::Missing);
        Ok(Self {
            slots,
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
    ) -> Result<(), MirVerificationError> {
        if let Instruction::Move { src, .. } = instruction {
            return self.record(dst, Definition::Alias(src.temp), context);
        }
        let index = match instruction {
            Instruction::LoadConst { constant, .. } => constant.aggregate_index(),
            Instruction::ReadAggregateIndex { base, index, .. } if matches!(function.temp_type(base.temp), Some(MirTy::Value(ty)) if matches!(ty.kind(), TyKind::Tuple(_))) =>
            {
                self.tuple_reads
                    .try_reserve(1)
                    .map_err(|_| context.error(Error::Allocation))?;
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
        &mut self,
        function: &MirFunction,
        context: Context<'_>,
    ) -> Result<TupleFields, MirVerificationError> {
        let mut fields = try_capacity(self.tuple_reads.len(), context)?;
        for &(context, base, index, dst) in &self.tuple_reads {
            context.check_cancel()?;
            let Some(MirTy::Value(base_ty)) = function.temp_type(base.temp) else {
                unreachable!("checked tuple receiver");
            };
            let TyKind::Tuple(items) = base_ty.kind() else {
                unreachable!("checked tuple receiver");
            };
            let position = tuple_index(&mut self.slots, index.temp, context)?;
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
    ) -> Result<(), MirVerificationError> {
        for &parameter in parameters {
            context.check_cancel()?;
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
            context.check_cancel()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuple_indices_follow_a_shared_tail_and_reject_a_cycle() {
        let context = Context {
            function: None,
            block: None,
            instruction: None,
            span: None,
            cancel: &Default::default(),
        };
        let chain = || {
            (1..=32_768)
                .map(|i| Definition::Alias(TempId::new(i)))
                .collect::<Vec<_>>()
        };
        let mut slots = chain();
        slots.push(Definition::Index(7));
        for index in 0..slots.len() {
            assert_eq!(
                tuple_index(&mut slots, TempId::new(index), context).unwrap(),
                7
            );
        }
        let mut cycle = chain();
        cycle.push(Definition::Alias(TempId::new(1)));
        assert!(matches!(
            tuple_index(&mut cycle, TempId::new(0), context)
                .unwrap_err()
                .kind,
            Error::Contract(ContractError::InvalidOperation {
                reason: "tuple index must be a constant"
            })
        ));
    }
}
