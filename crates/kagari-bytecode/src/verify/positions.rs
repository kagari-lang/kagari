//! Instruction starts shared by verification and execution. Relocation
//! preserves word widths, including prefixes and extension words.

use super::{Budget, VerifyError, allocate};
use crate::word::DecodedInstruction;
use std::sync::Arc;

#[derive(Debug, Default, Clone, Copy)]
struct Block {
    first: u32,
    starts: u32,
}

/// One bit per word and the rank of each block's first instruction.
/// A sequence of single-word instructions needs no heap allocation.
#[derive(Debug, Clone)]
pub struct InstructionStarts {
    // Shared with deferred F6 validation until the first diagnostic lookup.
    blocks: Option<Arc<[Block]>>,
    words: u32,
    count: u32,
}

impl InstructionStarts {
    pub(super) fn scan(
        words: usize,
        decoded: &[DecodedInstruction],
        budget: &Budget<'_>,
    ) -> Result<Self, VerifyError> {
        // Both the P3 and complete decoders enforce MAX_FUNCTION_WORDS.
        let count = decoded.len() as u32;
        let blocks = if decoded.len() == words {
            None
        } else {
            let len = words.div_ceil(32);
            let mut blocks = allocate(len, "instruction starting positions")?;
            blocks.resize(len, Block::default());
            for (index, op) in decoded.iter().enumerate() {
                budget.check()?;
                let block = &mut blocks[op.start_pc / 32];
                if block.starts == 0 {
                    block.first = index as u32;
                }
                block.starts |= 1 << (op.start_pc % 32);
            }
            // A final extension can be the sole word in its block.
            if let Some(last) = blocks.last_mut()
                && last.starts == 0
            {
                last.first = count;
            }
            Some(blocks.into())
        };
        Ok(Self {
            blocks,
            words: words as u32,
            count,
        })
    }

    /// Return the ordinal only for an instruction start, including a Wide prefix.
    #[inline]
    pub fn instruction(&self, word: usize) -> Option<u32> {
        if word >= self.words as usize {
            return None;
        }
        let Some(blocks) = &self.blocks else {
            return Some(word as u32);
        };
        let block = blocks[word / 32];
        let bit = 1 << (word % 32);
        (block.starts & bit != 0).then(|| block.first + (block.starts & (bit - 1)).count_ones())
    }

    /// Map even a non-start word to the ordinal of the enclosing instruction.
    pub fn containing(&self, word: usize) -> Option<u32> {
        if word >= self.words as usize {
            return None;
        }
        let Some(blocks) = &self.blocks else {
            return Some(word as u32);
        };
        let block = blocks[word / 32];
        let through = block.starts & (u32::MAX >> (31 - word % 32));
        Some(block.first + through.count_ones() - 1)
    }

    /// Return the original first word PC of an instruction ordinal.
    pub fn word(&self, ordinal: u32) -> Option<usize> {
        if ordinal >= self.count {
            return None;
        }
        let Some(blocks) = &self.blocks else {
            return Some(ordinal as usize);
        };
        let index = blocks.partition_point(|block| block.first <= ordinal) - 1;
        let Block { first, mut starts } = blocks[index];
        for _ in first..ordinal {
            starts &= starts - 1;
        }
        Some(index * 32 + starts.trailing_zeros() as usize)
    }
}
