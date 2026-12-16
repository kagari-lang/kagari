//! Effect bounds of complete expansions in one installed image.
use super::guards::Guards;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{JitBody, JitInstruction, NativeEffect, ScalarTerminator},
};

/// The complete effect and its local branch proofs share a binding lifetime.
#[derive(Default)]
pub struct Summary {
    pub effect: NativeEffect,
    pub guards: Guards,
}

/// Summarize every body under its exact current bindings and direct
/// heap layout. Recompute on rebinding. Missing bodies, indirect calls
/// and unresolved guards conservatively require Runtime. A surviving
/// machine call still needs independent stack and frame admission.
pub fn summarize(
    bodies: &[Option<JitBody>],
    cancel: &CancellationToken,
) -> Result<Vec<Summary>, Cancelled> {
    let mut summaries = Vec::with_capacity(bodies.len());
    let mut callers = vec![Vec::new(); bodies.len()];
    let mut work = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        cancel.check()?;
        let mut summary = Summary::default();
        if let Some(body) = body {
            summary.guards = Guards::derive(body, cancel)?;
            summary.effect = local(body, i, &summary.guards, &mut callers, cancel)?;
        }
        if summary.effect != NativeEffect::Local {
            work.push(i);
        }
        summaries.push(summary);
    }

    // Propagate increases only. Each body can rise at most twice, even
    // in a recursive group. A cycle alone does not imply a heap effect.
    while let Some(child) = work.pop() {
        cancel.check()?;
        for &caller in &callers[child] {
            cancel.check()?;
            if summaries[caller].effect < summaries[child].effect {
                summaries[caller].effect = summaries[child].effect;
                work.push(caller);
            }
        }
    }
    Ok(summaries)
}

fn local(
    body: &JitBody,
    caller: usize,
    guards: &Guards,
    callers: &mut [Vec<usize>],
    cancel: &CancellationToken,
) -> Result<NativeEffect, Cancelled> {
    let mut effect = NativeEffect::Local;
    for block in &body.blocks {
        cancel.check()?;
        if EXECUTION_CANCELLATION
            && matches!(
                block.terminator,
                ScalarTerminator::Jump { poll: Some(_), .. } | ScalarTerminator::ForLoop { .. }
            )
        {
            return Ok(NativeEffect::Runtime);
        }
        for op in &block.instructions {
            cancel.check()?;
            if let JitInstruction::Direct(site) = op
                && !EXECUTION_CANCELLATION
                && site.captures.is_none()
                && let Some(edges) = callers.get_mut(site.target)
            {
                edges.push(caller);
            } else {
                effect = effect.max(guards.effect(op));
                if effect == NativeEffect::Runtime {
                    return Ok(effect);
                }
            }
        }
    }
    Ok(effect)
}
