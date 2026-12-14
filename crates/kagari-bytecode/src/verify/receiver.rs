//! Single-definition reference origins over the admitted local register banks.

use kagari_exec::ids::FunctionRef;

use super::{
    Budget, KnownReceiver, VerifyError,
    flow::{Cfg, Step},
};
use crate::word::{DecodedInstruction, Opcode, Operands};

// A long chain or a cycle only loses an optimization. No path expansion.
const MAX_COPIES: usize = 8;

#[derive(Clone, Copy)]
enum Definition {
    Vacant,
    Single(u32),
    Unknown,
}

/// Definite initialization proves every reachable read has an incoming value.
/// Count writes over the entire reachable CFG, including late backedges.
/// Re-executing a sole writer in a loop preserves its constructor site, never
/// its dynamic payload. Captures and user parameters are incoming definitions.
pub(super) fn collect(
    index: usize,
    refs: usize,
    incoming: usize,
    code: &[DecodedInstruction],
    steps: &[Step],
    flow: &Cfg,
    budget: &Budget<'_>,
) -> Result<Vec<KnownReceiver>, VerifyError> {
    // One scratch entry per verified reference local. Two linear sweeps
    // bounded by the product word limit, plus a fixed walk per dynamic call.
    let mut definitions = vec![Definition::Vacant; refs];
    definitions[..incoming].fill(Definition::Unknown);
    for (_, range) in flow.reachable() {
        for ordinal in range {
            budget.check()?;
            let effect = &steps[ordinal].effect;
            if let Some(slot) = effect.temporary_write
                && let Some(entry) = definitions.get_mut(slot as usize)
            {
                *entry = Definition::Unknown;
            }
            if let Some(slot) = effect.write
                && let Some(entry) = definitions.get_mut(slot as usize)
            {
                *entry = match *entry {
                    Definition::Vacant => Definition::Single(ordinal as u32),
                    _ => Definition::Unknown,
                };
            }
        }
    }

    let mut known = Vec::new();
    for (_, range) in flow.reachable() {
        for ordinal in range {
            budget.check()?;
            let (receiver, expected) = match code[ordinal].operands {
                Operands::CallClosure { receiver, .. } => (receiver, Opcode::MakeClosure),
                Operands::CallInterface { receiver, .. } => (receiver, Opcode::MakeInterface),
                _ => continue,
            };
            if let Some(constructor) = origin(receiver, expected, &definitions, code) {
                known.push(KnownReceiver {
                    function: FunctionRef::new(index),
                    call: ordinal as u32,
                    constructor,
                });
            }
        }
    }
    Ok(known)
}

fn origin(
    mut slot: u32,
    expected: Opcode,
    definitions: &[Definition],
    code: &[DecodedInstruction],
) -> Option<u32> {
    for _ in 0..=MAX_COPIES {
        let Definition::Single(writer) = definitions[slot as usize] else {
            return None;
        };
        let op = &code[writer as usize];
        if op.opcode == expected {
            return Some(writer);
        }
        let (Opcode::MoveRef, Operands::Ab { b, .. }) = (op.opcode, op.operands) else {
            return None;
        };
        slot = b;
    }
    None
}
