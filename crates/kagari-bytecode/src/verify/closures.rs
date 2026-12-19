//! Incoming capture layout, derived from words and cold slot types before code admission.

use super::{ClosureEntry, Record, Rule, VerifyError};
use crate::{
    program::{CompactFunction, CompactProgram, contract::BodyRole},
    word::{Opcode, Operands, decode_at},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{abi::representation::SlotBank, decode_limits::MAX_INSTRUCTIONS};

pub(crate) fn collect(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<Vec<Option<ClosureEntry>>, VerifyError> {
    let mut remaining = MAX_INSTRUCTIONS;
    program
        .functions
        .iter()
        .enumerate()
        .map(|(index, function)| {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            if matches!(function.role, BodyRole::Captured | BodyRole::Resume) {
                collect_entry(function, &mut remaining, cancel)
                    .map(Some)
                    .map_err(|error| error.at(Record::Function(index)))
            } else {
                Ok(None)
            }
        })
        .collect()
}

fn collect_entry(
    function: &CompactFunction,
    remaining: &mut usize,
    cancel: &CancellationToken,
) -> Result<ClosureEntry, VerifyError> {
    let mut entry_pc = 0;
    let mut refs = 0;
    let mut scalars = 0;
    let mut captures = Vec::new();
    while entry_pc < function.words.len() {
        cancel.check().map_err(|_| VerifyError::Cancelled)?;
        let instruction = decode_at(&function.words, entry_pc).map_err(|_| {
            Rule::Word
                .invalid("invalid closure entry word")
                .at_pc(entry_pc)
        })?;
        let (bank, count, slots) = match instruction.opcode {
            Opcode::CaptureRef => (SlotBank::Ref, &mut refs, &function.refs),
            Opcode::CaptureScalar => (SlotBank::Scalar, &mut scalars, &function.scalars),
            _ => break,
        };
        Rule::Root
            .require(
                matches!(instruction.operands, Operands::A { a } if a as usize == *count),
                "closure capture must extend the incoming bank prefix",
            )
            .map_err(|error| error.at_pc(entry_pc))?;
        let slot = slots.get(*count).ok_or(
            Rule::Word
                .invalid("closure capture local index")
                .at_pc(entry_pc),
        )?;
        Rule::Root
            .require(
                slot.bank() == bank && !slot.semantic_type().is_never(),
                "invalid closure capture carrier",
            )
            .map_err(|error| error.at_pc(entry_pc))?;
        *remaining = remaining
            .checked_sub(1)
            .ok_or(VerifyError::Limit("total closure captures"))?;
        captures.push(slot.clone());
        *count += 1;
        entry_pc = instruction.next_pc;
    }
    Rule::Edge.require(
        entry_pc < function.words.len(),
        "closure body has no executable entry",
    )?;
    Ok(ClosureEntry {
        entry_pc,
        refs,
        scalars,
        captures: captures.into_boxed_slice(),
    })
}
