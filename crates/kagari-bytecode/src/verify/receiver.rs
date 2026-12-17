//! Verified constructor and use facts over admitted reference locals.

use kagari_exec::ids::FunctionRef;

use super::{
    Budget, KnownReceiver, VerifyError,
    flow::{Cfg, Step},
};
use crate::word::{DecodedInstruction, Opcode, Operands};
use kagari_exec::abi::representation::SlotType;

// A long chain or a cycle only loses an optimization. No path expansion.
const MAX_COPIES: usize = 8;

#[derive(Clone, Copy, Default)]
enum Definition {
    #[default]
    Vacant,
    Single(u32),
    Unknown,
}

#[derive(Clone, Copy, Default)]
struct Local {
    writer: Definition,
    accessed: bool,
}

#[derive(Debug, Default)]
pub(super) struct Receivers {
    pub(super) calls: Vec<KnownReceiver>,
    pub(super) length_bindings: Vec<u32>,
}

pub(super) fn constructor(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::StrConcatN
            | Opcode::MakeArrayScalar
            | Opcode::MakeArrayRef
            | Opcode::ArrayRepeatScalar
            | Opcode::ArrayRepeatRef
    )
}

fn array_receiver(op: DecodedInstruction) -> Option<u32> {
    match op.operands {
        Operands::Abc { a, .. }
            if matches!(
                op.opcode,
                Opcode::ArrayGetRef
                    | Opcode::ArrayGetScalar
                    | Opcode::ArraySetRef
                    | Opcode::ArraySetScalar
            ) =>
        {
            Some(a)
        }
        _ => None,
    }
}

/// Definite initialization proves every reachable read has an incoming value.
/// Count writes over the entire reachable CFG, including late backedges.
/// Re-executing a sole writer in a loop preserves its constructor site, never
/// its dynamic payload. Captures and user parameters are incoming definitions.
pub(super) fn collect(
    index: usize,
    refs: &[SlotType],
    incoming: usize,
    code: &[DecodedInstruction],
    steps: &[Step],
    flow: &Cfg,
    budget: &Budget<'_>,
) -> Result<Receivers, VerifyError> {
    // Single-writer origins need two linear sweeps and a fixed walk per
    // dynamic call. Native projection handles indexed uses that need
    // reaching definitions, including the intermediate array in StrConcatN.
    let mut locals = vec![Local::default(); refs.len()];
    for local in &mut locals[..incoming] {
        local.writer = Definition::Unknown;
    }
    let mut known = Receivers::default();
    for (_, range) in flow.reachable() {
        for ordinal in range {
            budget.check()?;
            let effect = &steps[ordinal].effect;
            if let Some(root) = array_receiver(code[ordinal]) {
                locals[root as usize].accessed = true;
            }
            if let Some(slot) = effect.temporary_write
                && let Some(local) = locals.get_mut(slot as usize)
            {
                local.writer = Definition::Unknown;
            }
            if let Some(slot) = effect.write
                && let Some(local) = locals.get_mut(slot as usize)
            {
                local.writer = match local.writer {
                    Definition::Vacant => Definition::Single(ordinal as u32),
                    _ => Definition::Unknown,
                };
            }
        }
    }

    // A constructor binding can supply a dynamic length to an
    // expansion. A per-use proof can remove the comparison entirely.
    for (_, range) in flow.reachable() {
        for ordinal in range {
            budget.check()?;
            let op = code[ordinal];
            if constructor(op.opcode)
                && let Some(dst) = steps[ordinal].effect.write
                && locals[dst as usize].accessed
                && matches!(locals[dst as usize].writer,Definition::Single(i) if i as usize==ordinal)
            {
                known.length_bindings.push(op.start_pc as u32);
                continue;
            }
            let (receiver, expected) = match op.operands {
                Operands::CallClosure { receiver, .. } => (receiver, Opcode::MakeClosure),
                Operands::CallInterface { receiver, .. } => (receiver, Opcode::MakeInterface),
                _ => continue,
            };
            if let Some(constructor) = origin(receiver, expected, &locals, code) {
                known.calls.push(KnownReceiver {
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
    locals: &[Local],
    code: &[DecodedInstruction],
) -> Option<u32> {
    for _ in 0..=MAX_COPIES {
        let Definition::Single(writer) = locals[slot as usize].writer else {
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
