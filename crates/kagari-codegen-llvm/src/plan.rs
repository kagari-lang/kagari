//! Schedule only complete, fixed, unframed scalar subgraphs for private calls.
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{check_cancel, effects, graph::Graph, guards::Guards},
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::{JitBody, NativeEffect};
use std::{collections::VecDeque, ops::Range, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Convention {
    /// Preserve ordinary transfer requirements, including cancellation.
    Unbound,
    /// Public entry with no stateful transfers. Keep references in SSA.
    Entry,
    /// A typed local implementation and its public adapter.
    Core,
}

pub(super) struct Plan {
    callers: Vec<Vec<usize>>,
    remaining: Vec<usize>,
    ready: VecDeque<usize>,
    conventions: Vec<Convention>,
    guards: Vec<Arc<Guards>>,
    pending: Range<usize>,
}

impl Plan {
    pub(super) fn new(
        graph: &Graph<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let bodies = graph.bodies();
        let effects = effects::summarize(graph, cancel)?;
        let (mut conventions, guards): (Vec<_>, Vec<_>) = effects
            .bodies
            .into_iter()
            .map(|summary| {
                let convention = if summary.effect() == NativeEffect::Runtime {
                    Convention::Unbound
                } else {
                    Convention::Entry
                };
                (convention, summary.guards)
            })
            .unzip();
        let mut callers = effects.callers;
        let mut remaining = vec![0; bodies.len()];
        let banked = |i: usize| bodies[i].as_ref().is_some_and(JitBody::banked);
        for (target, sites) in callers.iter_mut().enumerate() {
            check_cancel(cancel)?;
            // Even a semantically local callee requires Runtime when the
            // caller stages references. No private root ABI is in use.
            sites.retain(|&caller| {
                if banked(caller) {
                    conventions[caller] = Convention::Unbound;
                }
                conventions[caller] != Convention::Unbound
            });
            if !sites.is_empty() && !banked(target) && conventions[target] == Convention::Entry {
                conventions[target] = Convention::Core;
            }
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
            conventions,
            guards,
            pending: 0..bodies.len(),
        })
    }

    pub(super) fn next(&mut self) -> Option<(usize, Convention, &Guards)> {
        let Some(index) = self.ready.pop_front() else {
            // Cycles and callers of unavailable bodies require admission.
            // Only private definitions can discharge a dependency.
            let index = self.pending.find(|&i| self.remaining[i] != 0)?;
            return Some((index, Convention::Unbound, &self.guards[index]));
        };
        Some((index, self.conventions[index], &self.guards[index]))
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
