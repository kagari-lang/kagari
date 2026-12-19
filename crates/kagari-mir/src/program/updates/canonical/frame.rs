//! Ordered frame records keep function-sized inventories out of nested operands.

use super::Rows;
use crate::function::{MirCarrier, MirFunction};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::ValueType,
    updates::{CanonicalInstruction, CanonicalOperand as Operand, UpdateError},
};
use kagari_types::ty::Ty;
use std::collections::BTreeMap;

// MIR opcodes 1..=3 describe the block, instruction and terminator.
const HEADER: u32 = 0;
const PARAMETER: u32 = 4;
const LOCAL: u32 = 5;
const TEMPORARY: u32 = 6;
const LOCAL_CELL: u32 = 7;
const TEMPORARY_CELL: u32 = 8;

pub(super) fn encode(
    function: &MirFunction,
    output: &mut Rows<'_>,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    let types = &function.semantic;
    let carriers = &function.carriers;
    let result = types.result.as_ref().ok_or(UpdateError::InvalidEvidence)?;
    output.push(CanonicalInstruction {
        payload: Vec::new(),
        opcode: HEADER,
        operands: vec![
            Operand::Block(index(function.entry.index())?),
            Operand::Representation(function.return_type),
            Operand::Type(result.clone()),
        ],
    })?;
    if types.params.len() != function.params.len() {
        return Err(UpdateError::InvalidEvidence);
    }
    for (position, parameter) in function.params.iter().enumerate() {
        cancel.check()?;
        let ty = types
            .params
            .get(&position)
            .ok_or(UpdateError::InvalidEvidence)?;
        output.push(CanonicalInstruction {
            payload: Vec::new(),
            opcode: PARAMETER,
            operands: vec![
                Operand::Local(index(position)?),
                Operand::Local(index(parameter.local.index())?),
                Operand::Representation(parameter.ty),
                Operand::Type(ty.clone()),
            ],
        })?;
    }
    slots(
        function.locals.iter().map(|slot| slot.ty),
        &types.locals,
        &carriers.locals,
        (LOCAL, LOCAL_CELL),
        output,
        cancel,
    )?;
    slots(
        function.temps.iter().map(|slot| slot.ty),
        &types.registers,
        &carriers.registers,
        (TEMPORARY, TEMPORARY_CELL),
        output,
        cancel,
    )
}

fn slots(
    representations: impl ExactSizeIterator<Item = ValueType>,
    types: &BTreeMap<usize, Ty>,
    carriers: &BTreeMap<usize, MirCarrier>,
    (ordinary, cell): (u32, u32),
    output: &mut Rows<'_>,
    cancel: &CancellationToken,
) -> Result<(), UpdateError> {
    let len = representations.len();
    if types.last_key_value().is_some_and(|(&key, _)| key >= len)
        || carriers
            .last_key_value()
            .is_some_and(|(&key, _)| key >= len)
    {
        return Err(UpdateError::InvalidEvidence);
    }
    for (position, representation) in representations.enumerate() {
        cancel.check()?;
        let opcode = match carriers.get(&position) {
            None => ordinary,
            Some(MirCarrier::Cell) => cell,
        };
        let mut operands = vec![
            Operand::Local(index(position)?),
            Operand::Representation(representation),
        ];
        if let Some(ty) = types.get(&position) {
            operands.push(Operand::Type(ty.clone()));
        }
        output.push(CanonicalInstruction {
            payload: Vec::new(),
            opcode,
            operands,
        })?;
    }
    Ok(())
}

fn index(value: usize) -> Result<u32, UpdateError> {
    u32::try_from(value).map_err(|_| UpdateError::LimitExceeded)
}
