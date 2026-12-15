//! Incoming capture layout, derived from words and cold slot types before code admission.

use super::{ClosureEntry, VerifyError, require};
use crate::{
    program::{CompactFunction, CompactProgram},
    word::{Opcode, Operands, decode_at},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::SlotBank,
    decode_limits::{MAX_INSTRUCTIONS, MAX_NESTED_RECORDS},
    exec_types::{ClosureKind, GeneratedEntry},
};

pub(crate) fn collect(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<Vec<Option<ClosureEntry>>, VerifyError> {
    let mut remaining = MAX_INSTRUCTIONS;
    program
        .functions
        .iter()
        .map(|function| {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            if matches!(
                function.identity.generated.as_deref(),
                Some(GeneratedEntry::Closure { .. })
            ) || matches!(
                function.identity.generated.as_deref(),
                Some(GeneratedEntry::AsyncResume { factory }) if matches!(
                    factory.generated.as_deref(),
                    Some(GeneratedEntry::Closure { kind: ClosureKind::AsyncFactory, .. })
                )
            ) {
                collect_entry(function, &mut remaining, cancel).map(Some)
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
        let instruction = decode_at(&function.words, entry_pc)
            .map_err(|_| VerifyError::InvalidProduct("invalid closure entry word"))?;
        let (bank, count, slots) = match instruction.opcode {
            Opcode::CaptureRef => (SlotBank::Ref, &mut refs, &function.refs),
            Opcode::CaptureScalar => (SlotBank::Scalar, &mut scalars, &function.scalars),
            _ => break,
        };
        require(
            matches!(instruction.operands, Operands::A { a } if a as usize == *count),
            "closure capture must extend the incoming bank prefix",
        )?;
        let slot = slots
            .get(*count)
            .ok_or(VerifyError::InvalidProduct("closure capture local index"))?;
        require(
            slot.bank() == bank && !slot.semantic_type().is_never(),
            "invalid closure capture carrier",
        )?;
        if captures
            .len()
            .saturating_add(function.signature.params.len())
            >= MAX_NESTED_RECORDS
        {
            return Err(VerifyError::Limit("closure entry parameters"));
        }
        *remaining = remaining
            .checked_sub(1)
            .ok_or(VerifyError::Limit("total closure captures"))?;
        captures.push(slot.clone());
        *count += 1;
        entry_pc = instruction.next_pc;
    }
    require(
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
