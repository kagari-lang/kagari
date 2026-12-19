//! Entry-rooted CFG dominance for unpublished MIR analyses and transforms.

use super::BasicBlock;
use crate::ids::BlockId;
use smallvec::SmallVec;

#[cfg(test)]
mod tests;

/// A snapshot of a function's CFG. Instruction and edge-argument edits do not
/// invalidate it; changes to the entry, block IDs or successors do.
pub(crate) struct BlockDominance {
    rpo: Vec<BlockId>,
    predecessors: Vec<Vec<(BlockId, usize)>>,
    idoms: Vec<Option<BlockId>>,
    children: Vec<Vec<BlockId>>,
}

impl BlockDominance {
    /// Compute dominance for a structurally valid CFG (valid entry, terminators
    /// and targets). SSA definitions and edge argument types need not be verified.
    /// `charge` accounts for scratch initialization, CFG visits and the fixed
    /// point, and can abort with the caller's budget or cancellation error.
    pub(crate) fn compute<E>(
        entry: BlockId,
        blocks: &[BasicBlock],
        mut charge: impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Self, E> {
        let rpo = reverse_postorder(entry, blocks, &mut charge)?;
        charge(blocks.len().saturating_mul(3))?;
        let mut tree = Self {
            rpo,
            predecessors: vec![Vec::new(); blocks.len()],
            idoms: vec![None; blocks.len()],
            children: vec![Vec::new(); blocks.len()],
        };
        for (index, block) in blocks.iter().enumerate() {
            charge(1)?;
            for (ordinal, target) in successors(block).into_iter().enumerate() {
                charge(1)?;
                tree.predecessors[target.index()].push((BlockId::new(index), ordinal));
            }
        }
        tree.solve(entry, &mut charge)?;
        for index in 1..tree.rpo().len() {
            charge(1)?;
            let block = tree.rpo()[index];
            let parent = tree.idom(block).expect("reachable non-entry block");
            tree.children[parent.index()].push(block);
        }
        Ok(tree)
    }

    /// Reachable blocks in CFG reverse postorder, starting at entry. Every
    /// immediate dominator precedes its children; the order is not a tree walk.
    pub(crate) fn rpo(&self) -> &[BlockId] {
        &self.rpo
    }

    /// Immediate strict dominator. Entry and unreachable blocks return `None`.
    pub(crate) fn idom(&self, block: BlockId) -> Option<BlockId> {
        self.idoms[block.index()]
    }

    /// Immediate dominator-tree children, ordered by CFG RPO. Unreachable blocks
    /// have no children. A tree walk can use entry/exit to scope SSA renaming.
    pub(crate) fn children(&self, block: BlockId) -> &[BlockId] {
        &self.children[block.index()]
    }

    /// All incoming CFG edges as `(source block, successor ordinal)`, in source
    /// block ID and then successor order. Includes unreachable sources and both
    /// halves of a same-target branch, so callers can update each edge's args.
    /// Only reachable sources contribute to dominance.
    pub(crate) fn predecessors(&self, block: BlockId) -> &[(BlockId, usize)] {
        &self.predecessors[block.index()]
    }

    fn solve<E>(
        &mut self,
        entry: BlockId,
        charge: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<(), E> {
        charge(self.idoms.len())?;
        let mut rank = vec![0; self.idoms.len()];
        for (index, &block) in self.rpo().iter().enumerate() {
            charge(1)?;
            rank[block.index()] = index;
        }
        // Cooper–Harvey–Kennedy's iterative RPO algorithm (also Cranelift
        // 0.137.1's SimpleDominatorTree). Initialized chains intersect at their
        // nearest common ancestor. Revisit backedges, including irreducible ones,
        // until the immediate dominators stop changing; charge every chain step.
        self.idoms[entry.index()] = Some(entry);
        loop {
            charge(1)?;
            let mut changed = false;
            for index in 1..self.rpo().len() {
                charge(1)?;
                let block = self.rpo()[index];
                let mut parent = None;
                for &(source, _) in self.predecessors(block) {
                    charge(1)?;
                    if self.idoms[source.index()].is_some() {
                        parent = Some(if let Some(other) = parent {
                            intersect(&rank, &self.idoms, source, other, charge)?
                        } else {
                            source
                        });
                    }
                }
                debug_assert!(parent.is_some(), "RPO has a visited predecessor");
                changed |= self.idoms[block.index()] != parent;
                self.idoms[block.index()] = parent;
            }
            if !changed {
                break;
            }
        }
        self.idoms[entry.index()] = None;
        Ok(())
    }
}

fn intersect<E>(
    rank: &[usize],
    idoms: &[Option<BlockId>],
    mut a: BlockId,
    mut b: BlockId,
    charge: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<BlockId, E> {
    while a != b {
        charge(1)?;
        let later = if rank[a.index()] > rank[b.index()] {
            &mut a
        } else {
            &mut b
        };
        *later = idoms[later.index()].expect("initialized dominator chain");
    }
    Ok(a)
}

enum Visit {
    Enter(BlockId),
    Exit(BlockId),
}

/// Entry-reachable blocks in reverse postorder, including cycles with no exit.
pub(crate) fn reverse_postorder<E>(
    entry: BlockId,
    blocks: &[BasicBlock],
    charge: &mut impl FnMut(usize) -> Result<(), E>,
) -> Result<Vec<BlockId>, E> {
    charge(blocks.len())?;
    let mut visited = vec![false; blocks.len()];
    let mut order = Vec::new();
    let mut pending = vec![Visit::Enter(entry)];
    while let Some(visit) = pending.pop() {
        charge(1)?;
        match visit {
            Visit::Enter(block) if !visited[block.index()] => {
                visited[block.index()] = true;
                pending.push(Visit::Exit(block));
                for target in successors(&blocks[block.index()]).into_iter().rev() {
                    pending.push(Visit::Enter(target));
                }
            }
            Visit::Exit(block) => order.push(block),
            Visit::Enter(_) => {}
        }
    }
    charge(order.len())?;
    order.reverse();
    Ok(order)
}

fn successors(block: &BasicBlock) -> SmallVec<[BlockId; 2]> {
    block
        .terminator
        .as_ref()
        .expect("CFG terminator")
        .successors()
}
