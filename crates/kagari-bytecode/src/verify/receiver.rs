//! Verified constructor and use facts over admitted reference locals.
mod length;

use kagari_exec::ids::FunctionRef;

use super::{
    Budget, KnownReceiver, ReferenceFact, VerifyError,
    flow::{Cfg, Step, Window},
};
use crate::{
    program::SlotType,
    word::{DecodedInstruction, Opcode, Operands},
};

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
    reads: u8,
    accessed: bool,
}

#[derive(Debug, Default)]
pub(super) struct Receivers {
    pub(super) calls: Vec<KnownReceiver>,
    pub(super) reference_facts: Vec<(u32, ReferenceFact)>,
}

pub(super) fn constructor(op: Opcode) -> bool {
    matches!(
        op,
        Opcode::MakeStruct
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

impl Local {
    fn constructor_use(
        self,
        code: &[DecodedInstruction],
        ordinal: usize,
        local_ranges: bool,
    ) -> Option<ReferenceFact> {
        if let (Opcode::MakeStruct, Operands::Construct { dst, .. }) =
            (code[ordinal].opcode, code[ordinal].operands)
            && !local_ranges
            && self.reads == 1
            && let Some(next) = code.get(ordinal + 1)
            && next.opcode == Opcode::MoveToOutRef
            && matches!(next.operands, Operands::Ab {b, ..} if b == dst)
        {
            return Some(ReferenceFact::Outgoing);
        }
        // A copy made on a previous iteration can still name an older
        // object. Bind only the destination itself, never such a copy.
        (self.accessed && matches!(self.writer, Definition::Single(i) if i as usize == ordinal))
            .then_some(ReferenceFact::Array)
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
    // dynamic call. Only unresolved array reads need the flow graph.
    let mut locals = vec![Local::default(); refs.len()];
    for local in &mut locals[..incoming] {
        local.writer = Definition::Unknown;
    }
    let mut local_ranges = false;
    let mut literals = false;
    for (_, range, reachable) in flow.blocks() {
        for ordinal in range {
            budget.check()?;
            let effect = &steps[ordinal].effect;
            // For elision, count even dead reads and decline range inputs
            // wholesale rather than expanding them a second time.
            local_ranges |= matches!(effect.window, Window::LocalRefs(_));
            for slot in effect.reads.into_iter().flatten() {
                if let Some(local) = locals.get_mut(slot as usize) {
                    local.reads = local.reads.saturating_add(1);
                }
            }
            if !reachable {
                continue;
            }
            literals |= matches!(code[ordinal].operands, Operands::MakeArray { .. });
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

    // A single constructor already supplies the count at every direct use.
    // Copies and redefinitions need the value reaching the indexed operation.
    let needs_extent = |slot: u32| {
        let local = locals[slot as usize];
        local.accessed
            && !matches!(local.writer, Definition::Single(i) if constructor(code[i as usize].opcode))
    };
    let extents = if literals && (0..refs.len() as u32).any(needs_extent) {
        length::derive(refs, code, steps, flow, budget, needs_extent)?
    } else {
        Vec::new()
    };
    let mut extents = extents.into_iter().peekable();
    let mut known = Receivers::default();
    for (_, range) in flow.reachable() {
        for ordinal in range {
            budget.check()?;
            let op = code[ordinal];
            if let Some((_, n)) = extents.next_if(|&(index, _)| index == ordinal) {
                known
                    .reference_facts
                    .push((op.start_pc as u32, ReferenceFact::Extent(n)));
                continue;
            }
            if constructor(op.opcode)
                && let Some(dst) = steps[ordinal].effect.write
                && let Some(usage) =
                    locals[dst as usize].constructor_use(code, ordinal, local_ranges)
            {
                known.reference_facts.push((op.start_pc as u32, usage));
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
