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
    /// Poll cancellation during traversal and fixed-point iteration.
    pub(crate) fn compute<E>(
        entry: BlockId,
        blocks: &[BasicBlock],
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<Self, E> {
        let rpo = reverse_postorder(entry, blocks, &mut check)?;
        check()?;
        let mut tree = Self {
            rpo,
            predecessors: vec![Vec::new(); blocks.len()],
            idoms: vec![None; blocks.len()],
            children: vec![Vec::new(); blocks.len()],
        };
        for (index, block) in blocks.iter().enumerate() {
            check()?;
            for (ordinal, target) in successors(block).into_iter().enumerate() {
                check()?;
                tree.predecessors[target.index()].push((BlockId::new(index), ordinal));
            }
        }
        tree.solve(entry, &mut check)?;
        for index in 1..tree.rpo().len() {
            check()?;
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
        check: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<(), E> {
        check()?;
        let mut rank = vec![0; self.idoms.len()];
        for (index, &block) in self.rpo().iter().enumerate() {
            check()?;
            rank[block.index()] = index;
        }
        // Cooper–Harvey–Kennedy's iterative RPO algorithm (also Cranelift
        // 0.137.1's SimpleDominatorTree). Initialized chains intersect at their
        // nearest common ancestor. Revisit backedges, including irreducible ones,
        // until the immediate dominators stop changing; check every chain step.
        self.idoms[entry.index()] = Some(entry);
        loop {
            check()?;
            let mut changed = false;
            for index in 1..self.rpo().len() {
                check()?;
                let block = self.rpo()[index];
                let mut parent = None;
                for &(source, _) in self.predecessors(block) {
                    check()?;
                    if self.idoms[source.index()].is_some() {
                        parent = Some(if let Some(other) = parent {
                            intersect(&rank, &self.idoms, source, other, check)?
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
    check: &mut impl FnMut() -> Result<(), E>,
) -> Result<BlockId, E> {
    while a != b {
        check()?;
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
    check: &mut impl FnMut() -> Result<(), E>,
) -> Result<Vec<BlockId>, E> {
    check()?;
    let mut visited = vec![false; blocks.len()];
    let mut order = Vec::new();
    let mut pending = vec![Visit::Enter(entry)];
    while let Some(visit) = pending.pop() {
        check()?;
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
    check()?;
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
