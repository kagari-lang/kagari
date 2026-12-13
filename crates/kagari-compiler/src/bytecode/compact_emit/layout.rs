//! Physical order is private to Compact. MIR IDs and analysis point IDs remain stable.
use super::{EmitError, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_mir::{
    function::{BasicBlock, MirFunction},
    ids::BlockId,
    instruction::Terminator,
};
use std::mem;

#[derive(Default)]
pub(super) struct BlockLayout {
    order: Vec<usize>,
    positions: Vec<usize>,
}

impl BlockLayout {
    pub(super) fn new(
        function: &MirFunction,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        // Visit false exits first so the true path normally falls through in
        // reverse postorder. Explicit post visits avoid native recursion on
        // deeply nested control flow. Preserve all unreachable blocks last.
        let count = function.blocks.len();
        let mut seen = vec![false; count];
        let mut order = Vec::with_capacity(count);
        let mut stack = vec![(function.entry.index(), false)];
        while let Some((id, exiting)) = stack.pop() {
            check_cancel(cancel)?;
            if exiting {
                order.push(id);
                continue;
            }
            if mem::replace(&mut seen[id], true) {
                continue;
            }
            stack.push((id, true));
            match *function.blocks[id]
                .terminator
                .as_ref()
                .expect("sealed terminator")
            {
                Terminator::Jump(target) => stack.push((target.index(), false)),
                Terminator::Branch {
                    then_block,
                    else_block,
                    ..
                } => {
                    stack.push((then_block.index(), false));
                    stack.push((else_block.index(), false));
                }
                Terminator::Return(_) | Terminator::Unreachable => {}
            }
        }
        order.reverse();
        if order.len() != count {
            for (index, reached) in seen.into_iter().enumerate() {
                check_cancel(cancel)?;
                if !reached {
                    order.push(index);
                }
            }
        }
        let mut positions = vec![0; count];
        for (position, &id) in order.iter().enumerate() {
            check_cancel(cancel)?;
            positions[id] = position;
        }
        Ok(Self { order, positions })
    }

    pub(super) fn forward(&self, from: usize, target: BlockId) -> bool {
        self.positions[target.index()] > self.positions[from]
    }

    pub(super) fn blocks<'a>(
        &'a self,
        function: &'a MirFunction,
    ) -> impl Iterator<Item = (usize, &'a BasicBlock)> {
        let logical = self.order.is_empty().then(|| function.emission_order());
        logical
            .into_iter()
            .flatten()
            .chain(self.order.iter().map(|&id| (id, &function.blocks[id])))
    }
}
