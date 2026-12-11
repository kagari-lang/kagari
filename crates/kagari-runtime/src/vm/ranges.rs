use kagari_bytecode::word::read::PreparedInstruction;
use kagari_types::range::RangeKind;

use super::{CallFrame, Execution, Fault};

// Verified against the fixed Core Bound<T> schema, not a provider choice.
const INCLUDED: u16 = 0;
const EXCLUDED: u16 = 1;
const UNBOUNDED: u16 = 2;

impl Execution<'_> {
    pub(super) fn make_range(
        &mut self,
        frame: CallFrame,
        instruction: PreparedInstruction,
        kind: RangeKind,
    ) -> Result<(), Fault> {
        self.poll_tail([0, 2])?;
        let scalar = |reg| self.scratch.scalars[frame.scalar_base as usize + reg as usize];
        let endpoints = [
            if kind.has_start() {
                scalar(instruction.b())
            } else {
                0
            },
            if kind.has_end() {
                scalar(instruction.c())
            } else {
                0
            },
        ];
        // The exact local type carries kind and width. Copy raw scalar bits;
        // an absent endpoint is never read, even if a real endpoint is zero.
        let object = self.heap.alloc_leaf(0, &endpoints)?;
        self.scratch.refs[frame.ref_base as usize + instruction.a() as usize] = object;
        Ok(())
    }

    pub(super) fn range_bound(
        &mut self,
        frame: CallFrame,
        instruction: PreparedInstruction,
        kind: RangeKind,
    ) -> Result<(), Fault> {
        self.check_cancel()?;
        let base = frame.ref_base as usize;
        let upper =
            self.scratch.scalars[frame.scalar_base as usize + instruction.c() as usize] != 0;
        let present = if upper {
            kind.has_end()
        } else {
            kind.has_start()
        };
        let object = if present {
            let range = self.scratch.refs[base + instruction.b() as usize];
            // SAFETY: the verified Range local is live in the active root bank.
            let [start, end] = unsafe { self.heap.scalars(range) }? else {
                return Err(Fault::InvalidAggregateLayout);
            };
            let tag = if upper && !kind.inclusive() {
                EXCLUDED
            } else {
                INCLUDED
            };
            let endpoint = if upper { *end } else { *start };
            self.poll_tail([0, 1])?;
            self.heap.alloc_leaf(tag, &[endpoint])?
        } else {
            self.poll_tail([0, 0])?;
            self.heap.alloc_leaf(UNBOUNDED, &[])?
        };
        self.scratch.refs[base + instruction.a() as usize] = object;
        Ok(())
    }
}
