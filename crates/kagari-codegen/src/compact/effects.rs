//! Effect bounds of complete expansions in one installed image.
use super::{graph::Graph, guards::Guards};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::jit::{JitBody, JitInstruction, NativeEffect};
use std::sync::Arc;

/// The complete effect and its local branch proofs share a binding lifetime.
#[derive(Default)]
pub struct Summary {
    required: NativeEffect,
    pub guards: Arc<Guards>,
}

impl Summary {
    /// All remaining indirect edges conservatively require Runtime.
    pub fn effect(&self) -> NativeEffect {
        self.required
    }
}

/// Transfer requirements and the direct edges used to prove them.
pub struct Image {
    pub bodies: Vec<Summary>,
    /// Incoming edges per target, one per site. Complete for callers
    /// proven Local. A Runtime barrier can stop further propagation.
    pub callers: Vec<Vec<usize>>,
}

/// Summarize every body under its exact current bindings and direct
/// heap layout. Recompute on rebinding. Missing bodies, indirect calls
/// and unresolved guards conservatively require Runtime. A surviving
/// machine call still needs independent stack and frame admission.
pub fn summarize(graph: &Graph<'_>, cancel: &CancellationToken) -> Result<Image, Cancelled> {
    let bodies = graph.bodies();
    let mut summaries = Vec::with_capacity(bodies.len());
    let mut callers = vec![Vec::new(); bodies.len()];
    let mut work = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        cancel.check()?;
        let mut summary = Summary::default();
        if let Some(body) = body {
            summary.guards = Arc::clone(&graph.analysis(i).expect("active SSA body").guards);
            local(body, i, &mut summary, &mut callers, cancel)?;
        }
        if summary.effect() != NativeEffect::Local {
            work.push(i);
        }
        summaries.push(summary);
    }

    // Each effect can rise twice. A cycle alone implies no heap effect.
    while let Some(child) = work.pop() {
        cancel.check()?;
        for &caller in &callers[child] {
            cancel.check()?;
            let inherited = summaries[child].required;
            let parent = &mut summaries[caller].required;
            let old = *parent;
            *parent = old.max(inherited);
            if old != *parent {
                work.push(caller);
            }
        }
    }
    Ok(Image {
        bodies: summaries,
        callers,
    })
}

fn local(
    body: &JitBody,
    caller: usize,
    summary: &mut Summary,
    callers: &mut [Vec<usize>],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let required = &mut summary.required;
    *required = NativeEffect::Local;
    for block in &body.blocks {
        cancel.check()?;
        for op in &block.instructions {
            cancel.check()?;
            if *required == NativeEffect::Runtime {
                return Ok(());
            }
            if let JitInstruction::Direct(site) = op
                && site.captures.is_none()
                && let Some(edges) = callers.get_mut(site.target)
            {
                edges.push(caller);
            } else {
                *required = (*required).max(summary.guards.effect(op));
            }
        }
    }
    Ok(())
}
