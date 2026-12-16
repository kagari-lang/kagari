//! Schedule only complete, fixed, unframed scalar subgraphs for private calls.
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{check_cancel, effects},
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::{JitBody, NativeEffect};
use std::{collections::VecDeque, ops::Range};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Convention {
    /// Preserve ordinary transfer requirements, including cancellation.
    Unbound,
    /// Local public entry with no private ingress.
    Entry,
    /// A typed local implementation and its public adapter.
    Core,
}

pub(super) struct Plan {
    callers: Vec<Vec<usize>>,
    remaining: Vec<usize>,
    ready: VecDeque<usize>,
    local: Vec<bool>,
    pending: Range<usize>,
}

impl Plan {
    pub(super) fn new(
        bodies: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let effects = effects::summarize(bodies, cancel)?;
        let local: Vec<_> = bodies
            .iter()
            .zip(effects.bodies)
            .map(|(body, summary)| {
                summary.effect() == NativeEffect::Local
                    && body.as_ref().is_some_and(|body| !body.banked())
            })
            .collect();
        let mut callers = effects.callers;
        let mut remaining = vec![0; bodies.len()];
        for sites in &mut callers {
            check_cancel(cancel)?;
            sites.retain(|&caller| local[caller]);
            for &caller in sites.iter() {
                check_cancel(cancel)?;
                remaining[caller] += 1;
            }
        }
        let ready = (0..bodies.len()).filter(|&i| remaining[i] == 0).collect();
        Ok(Self {
            callers,
            remaining,
            ready,
            local,
            pending: 0..bodies.len(),
        })
    }

    pub(super) fn next(&mut self) -> Option<(usize, Convention)> {
        let Some(index) = self.ready.pop_front() else {
            // Cycles and callers of unavailable bodies require admission.
            // Only private definitions can discharge a dependency.
            let index = self.pending.find(|&i| self.remaining[i] != 0)?;
            return Some((index, Convention::Unbound));
        };
        let convention = if !self.local[index] {
            Convention::Unbound
        } else if self.callers[index].is_empty() {
            Convention::Entry
        } else {
            Convention::Core
        };
        Some((index, convention))
    }

    pub(super) fn emitted_core(
        &mut self,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        for &caller in &self.callers[index] {
            check_cancel(cancel)?;
            self.remaining[caller] -= 1;
            if self.remaining[caller] == 0 {
                self.ready.push_back(caller);
            }
        }
        Ok(())
    }
}
