//! Physical outgoing roots for a single native frame. Slots below the
//! staged end are initialized, including holes. Slots above it are null
//! on standalone public paths. A core may leave stale words there
//! until publication. Uninitialized words require a pending private frame.
//! No machine state is needed to track this boundary.
use super::{BodyLowering, check_cancel};
use crate::{internal_error, jit::compact::banks::clear_words};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::{EnumOp, JitBody, JitInstruction, ScalarTerminator};

impl BodyLowering<'_> {
    pub(super) fn staged_limit(&self, count: u32) -> Result<u32, BackendCompileError> {
        self.outgoing_refs
            .start
            .checked_add(count)
            .filter(|&n| n <= self.outgoing_refs.end)
            .ok_or_else(|| internal_error("invalid staged root extent"))
    }

    // Normalize all incoming paths to a join, including predecessors
    // that staged nothing. A larger prefix on another edge adds only
    // nulls. The verifier's may-write union survives loss of exact types.
    pub(super) fn successor_limit(
        &self,
        body: &JitBody,
        end: &ScalarTerminator,
        cancel: &CancellationToken,
    ) -> Result<u32, BackendCompileError> {
        if !self.private_outgoing {
            return Ok(self.outgoing_refs.start);
        }
        let mut count = 0;
        for (edge, target) in end.successors().enumerate() {
            if edge != 0 && matches!(end, ScalarTerminator::Switch { .. }) {
                check_cancel(cancel)?;
            }
            let block = body
                .blocks
                .get(target)
                .ok_or_else(|| internal_error("unknown staged root successor"))?;
            count = count.max(block.staged_entry);
        }
        self.staged_limit(count)
    }

    pub(super) fn stage_root(&mut self, dst: u32) -> Result<(), BackendCompileError> {
        if !self.outgoing_refs.contains(&dst) {
            return Err(internal_error("invalid outgoing root destination"));
        }
        if self.region.is_some() {
            return Ok(());
        }
        self.initialize_to(dst)?;
        self.staged_end = self.staged_end.max(dst + 1);
        Ok(())
    }

    // Record consumption only after both the hit and miss have been
    // lowered from the same pre-operation state. An opaque effect may
    // preserve partial arguments. Its callback initialized the full bank.
    pub(super) fn consumed(&mut self, op: &JitInstruction) {
        if self.region.is_none()
            && matches!(
                op,
                JitInstruction::Call(_)
                    | JitInstruction::Direct(_)
                    | JitInstruction::Dispatch(_)
                    | JitInstruction::Inline(_)
                    | JitInstruction::Allocate(_)
                    | JitInstruction::Construct(_)
                    | JitInstruction::Concat { .. }
                    | JitInstruction::Primitive { .. }
                    | JitInstruction::Enum {
                        operation: EnumOp::Construct { .. },
                        ..
                    }
            )
        {
            self.staged_end = self.outgoing_refs.start;
        }
    }

    pub(super) fn initialize_to(&mut self, end: u32) -> Result<(), BackendCompileError> {
        if self.private_outgoing && self.staged_end < end {
            let roots = self.roots();
            clear_words(&mut self.builder, roots, self.staged_end..end)?;
        }
        Ok(())
    }

    // Initialize before reconstructing operands on a miss. Clearing at
    // the callback itself could discard a just-restored argument.
    pub(super) fn prepare_outgoing(&mut self) -> Result<(), BackendCompileError> {
        self.publish_copies()?;
        self.initialize_to(self.outgoing_refs.end)
    }

    // No child borrowed the suffix. Only the caller's staged prefix
    // can hold roots to retire, even after an actual scalar call.
    pub(super) fn retire_staged(&mut self) -> Result<(), BackendCompileError> {
        if self.region.is_none() && self.staged_end > self.outgoing_refs.start {
            let roots = self.roots();
            clear_words(
                &mut self.builder,
                roots,
                self.outgoing_refs.start..self.staged_end,
            )?;
        }
        Ok(())
    }

    // A child can borrow the entire suffix through its descendants.
    // Restore the public entry invariant even when no argument was staged.
    pub(super) fn clear_outgoing(&mut self) -> Result<(), BackendCompileError> {
        if !self.outgoing_refs.is_empty() {
            let roots = self.roots();
            clear_words(&mut self.builder, roots, self.outgoing_refs.clone())?;
        }
        Ok(())
    }
}
