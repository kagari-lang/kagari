//! Coalesce stable local reads and adjacent assignments into their frame slots.

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::representation::SlotBank;
use kagari_mir::{
    function::{MirFunction, MirTy},
    ids::LocalId,
    instruction::{Instruction, MirValue},
};

use crate::bytecode::compact_emit::{EmitError, check_cancel};

#[derive(Clone, Copy)]
struct LocalSlot {
    block: usize,
    local: LocalId,
    preceding_store: Option<usize>,
    initializing_store: Option<usize>,
}

#[derive(Clone, Copy, Default)]
struct Stores {
    written: bool,
    last: Option<(usize, usize)>,
}

impl Stores {
    fn preceding(self, block: usize) -> Option<usize> {
        self.last
            .and_then(|(owner, index)| (owner == block).then_some(index))
    }
}

pub(super) fn select(
    function: &MirFunction,
    cancel: &CancellationToken,
) -> Result<Vec<Option<LocalId>>, EmitError> {
    let mut selected = vec![None; function.temps.len()];
    let mut stores = vec![Stores::default(); function.locals.len()];
    for (block_id, block) in function.blocks.iter().enumerate() {
        check_cancel(cancel)?;
        for (index, instruction) in block.instructions.iter().enumerate() {
            check_cancel(cancel)?;
            match *instruction {
                Instruction::LoadLocal { dst, local }
                    if matches!(function.local_type(local), Some(MirTy::Value(ty))
                        if SlotBank::for_value(ty) == SlotBank::Scalar
                            || !function.debug.observes_statement(block.instruction_spans[index])) =>
                {
                    selected[dst.temp.index()] = Some(LocalSlot {
                        block: block_id,
                        local,
                        preceding_store: stores[local.index()].preceding(block_id),
                        initializing_store: None,
                    });
                }
                Instruction::StoreLocal { local, .. } => {
                    stores[local.index()] = Stores {
                        written: true,
                        last: Some((block_id, index)),
                    }
                }
                _ => {}
            }
            if let Some(Instruction::StoreLocal { local, src }) = block.instructions.get(index + 1)
                && instruction.output() == Some(*src)
                && let Some(MirTy::Value(ty)) = function.local_type(*local)
                && initializes_local(
                    instruction,
                    SlotBank::for_value(ty),
                    function
                        .debug
                        .observes_statement(block.instruction_spans[index + 1]),
                )
            {
                // These slots are written only after a successful operation.
                // No other instruction observes the two adjacent writes.
                selected[src.temp.index()] = Some(LocalSlot {
                    block: block_id,
                    local: *local,
                    preceding_store: Some(index + 1),
                    initializing_store: Some(index + 1),
                });
            }
        }
    }

    // The first walk establishes which homes can ever be rebound.
    // Replay positions only for those homes. An untouched input keeps
    // its original carrier across branches, calls and loop back edges.
    for history in &mut stores {
        history.last = None;
    }
    for (block_id, block) in function.blocks.iter().enumerate() {
        check_cancel(cancel)?;
        for (index, instruction) in block.instructions.iter().enumerate() {
            check_cancel(cancel)?;
            for input in instruction.inputs() {
                observe_use(&mut selected, &stores, block_id, index, input);
            }
            if let Instruction::StoreLocal { local, .. } = *instruction {
                stores[local.index()].last = Some((block_id, index));
            }
        }
        for input in block
            .terminator
            .as_ref()
            .expect("sealed terminator")
            .input()
            .into_iter()
            .chain(block.edge_arguments.iter().flatten().copied())
        {
            check_cancel(cancel)?;
            observe_use(
                &mut selected,
                &stores,
                block_id,
                block.instructions.len(),
                input,
            );
        }
    }
    Ok(selected
        .into_iter()
        .map(|slot| slot.map(|slot| slot.local))
        .collect())
}

fn initializes_local(instruction: &Instruction, bank: SlotBank, observed_store: bool) -> bool {
    match instruction {
        Instruction::Numeric { .. }
        | Instruction::Binary { .. }
        | Instruction::Convert { .. }
        | Instruction::Unary { .. } => bank == SlotBank::Scalar,
        // These operations stage inputs and commit only the final result to
        // the destination. A standalone observation still owns its store.
        Instruction::LoadConst { .. }
        | Instruction::Call { .. }
        | Instruction::ReadAggregateField { .. }
        | Instruction::ReadAggregateIndex { .. }
        | Instruction::ReadCell { .. }
        | Instruction::ReadEnumPayload { .. }
        | Instruction::MakeTuple { .. }
        | Instruction::MakeRange { .. }
        | Instruction::MakeArray { .. }
        | Instruction::RepeatArray { .. }
        | Instruction::MakeStruct { .. }
        | Instruction::MakeEnum { .. } => !observed_store,
        _ => false,
    }
}

fn observe_use(
    selected: &mut [Option<LocalSlot>],
    stores: &[Stores],
    block: usize,
    position: usize,
    input: MirValue,
) {
    let slot = &mut selected[input.temp.index()];
    // Only a frame-local store can replace its carrier. Mutating a referent
    // through an alias cannot change the reference held in this frame slot.
    if slot.is_some_and(|slot| {
        let history = stores[slot.local.index()];
        history.written
            && (slot.block != block
                || (slot.initializing_store != Some(position)
                    && history.preceding(block) != slot.preceding_store))
    }) {
        *slot = None;
    }
}
