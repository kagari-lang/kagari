//! Short identities for generated bodies seen by a dynamic JIT call.
//! A callable's weak entry pins its exact lease until the object dies.
//! Every successor shares the same pool, even across a dispatch-free image.
use super::{LinkError, PreparedFunc, StagedProgram, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{JitBody, JitInstruction, LeafExport},
};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Pool {
    minted: usize,
    free: Vec<u16>,
}

#[derive(Debug, Default)]
pub(super) struct ClosureTags {
    pool: Arc<Mutex<Pool>>,
    held: Vec<u16>,
}

impl ClosureTags {
    pub(super) fn link(
        previous: Option<&StagedProgram>,
        projected: &[Option<JitBody>],
        bodies: &mut [PreparedFunc],
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, LinkError> {
        let base = previous.and_then(|base| base.image.code.closure_tags.as_ref());
        if base.is_none() && (projected.is_empty() || EXECUTION_CANCELLATION) {
            return Ok(None);
        }
        let mut lease = base.map(Self::successor).unwrap_or_default();
        // The unlinked bodies are private. Mark each projected target once,
        // then replace every mark before specialization, even on exhaustion.
        let mut count = 0;
        let mut mark = |wire: usize| {
            let tag = &mut bodies[wire].closure_tag;
            if *tag == 0 && projected[wire].is_some() {
                *tag = 1;
                count += 1;
            }
        };
        for (wire, body) in projected.iter().enumerate() {
            poll(cancel)?;
            let Some(body) = body else { continue };
            // A residual call can reach a generated target absent from
            // every guarded arm, including in a later compilation batch.
            if matches!(body.export_leaf, Some(LeafExport::Closure { .. })) {
                mark(wire);
            }
            for block in &body.blocks {
                poll(cancel)?;
                for op in &block.instructions {
                    poll(cancel)?;
                    if let JitInstruction::Dispatch(group) = op {
                        for site in &group.arms {
                            mark(site.target);
                        }
                    }
                }
            }
        }
        if count > 0 {
            lease.issue(count);
            let mut tags = lease.held.iter().copied();
            for body in bodies {
                poll(cancel)?;
                if body.closure_tag != 0 {
                    body.closure_tag = tags.next().unwrap_or(0);
                }
            }
        }
        Ok(Some(lease))
    }

    fn successor(&self) -> Self {
        Self {
            pool: Arc::clone(&self.pool),
            held: Vec::new(),
        }
    }

    fn issue(&mut self, count: usize) {
        let count = count.min(usize::from(u16::MAX - 1));
        if self.held.try_reserve_exact(count).is_err() {
            return;
        }
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        let Pool { minted, free } = &mut *pool;
        // Zero uses the ordinary resolver and u16::MAX denotes a named function.
        let end = (*minted + count.saturating_sub(free.len())).min(usize::from(u16::MAX - 1));
        // Capacity covers every issued tag, including those in other leases.
        // If growth fails we can still use the already recycled suffix.
        if free.try_reserve(end - free.len()).is_ok() {
            free.extend((*minted + 1..=end).map(|n| n as u16));
            *minted = end;
        }
        let start = free.len().saturating_sub(count);
        self.held.extend(free.drain(start..));
    }
}

impl Drop for ClosureTags {
    fn drop(&mut self) {
        if !self.held.is_empty() {
            let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
            pool.free.extend_from_slice(&self.held);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ClosureTags;

    #[test]
    fn exhaustion_recovers_only_retired_tags_across_sibling_drafts() {
        let mut retained = ClosureTags::default();
        retained.issue(2);
        let mut draft = retained.successor();
        draft.issue(3);
        let bridge = retained.successor();
        let mut temporary = bridge.successor();
        temporary.issue(4);
        drop(temporary);
        let mut current = bridge.successor();
        current.issue(usize::from(u16::MAX));

        let mut live = [&retained.held[..], &draft.held, &current.held].concat();
        live.sort_unstable();
        assert!(live.into_iter().eq(1..u16::MAX));
        let mut empty = current.successor();
        empty.issue(1);
        assert!(empty.held.is_empty());

        let mut retired = draft.held.clone();
        drop(draft);
        let mut next = current.successor();
        next.issue(4);
        retired.sort_unstable();
        next.held.sort_unstable();
        assert_eq!(next.held, retired);
    }
}
