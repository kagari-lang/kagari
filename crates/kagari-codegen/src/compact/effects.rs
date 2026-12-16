//! Effect bounds of complete expansions in one installed image.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{JitBody, JitInstruction, NativeEffect, ScalarTerminator},
};

/// Summarize every body under its exact current bindings and direct
/// heap layout. Recompute on rebinding. Missing bodies, indirect calls
/// and unresolved guards conservatively require Runtime. A surviving
/// machine call still needs independent stack and frame admission.
pub fn summarize(
    bodies: &[Option<JitBody>],
    cancel: &CancellationToken,
) -> Result<Vec<NativeEffect>, Cancelled> {
    let mut effects = vec![NativeEffect::Runtime; bodies.len()];
    let mut callers = vec![Vec::new(); bodies.len()];
    let mut work = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        cancel.check()?;
        if let Some(body) = body {
            effects[i] = local(body, i, &mut callers, cancel)?;
        }
        if effects[i] != NativeEffect::Local {
            work.push(i);
        }
    }

    // Propagate increases only. Each body can rise at most twice, even
    // in a recursive group. A cycle alone does not imply a heap effect.
    while let Some(child) = work.pop() {
        cancel.check()?;
        for &caller in &callers[child] {
            cancel.check()?;
            if effects[caller] < effects[child] {
                effects[caller] = effects[child];
                work.push(caller);
            }
        }
    }
    Ok(effects)
}

fn local(
    body: &JitBody,
    caller: usize,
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
                effect = effect.max(op.effect());
                if effect == NativeEffect::Runtime {
                    return Ok(effect);
                }
            }
        }
    }
    Ok(effect)
}
