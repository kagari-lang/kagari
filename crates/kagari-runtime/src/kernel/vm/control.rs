use kagari_bytecode::compact::word::Opcode;

use super::{Execution, Fault};

impl Execution<'_> {
    /// Commit the checked update before testing the edge. The caller polls
    /// only for a taken edge, using its independently verified origin.
    pub(super) fn for_loop(
        &mut self,
        opcode: Opcode,
        index: usize,
        limit: usize,
        step: i32,
    ) -> Result<bool, Fault> {
        let before = self.scratch.scalars[index];
        let next = match opcode {
            Opcode::ForLoopI32 => (before as i32).checked_add(step).map(|value| value as u64),
            Opcode::ForLoopI64 => (before as i64)
                .checked_add(i64::from(step))
                .map(|value| value as u64),
            _ => unreachable!("linked induction opcode"),
        }
        .ok_or(Fault::Overflow)?;
        self.scratch.scalars[index] = next;
        Ok((next as i64) < (self.scratch.scalars[limit] as i64))
    }
}
