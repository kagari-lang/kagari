//! Effect bounds of complete expansions in one installed image.
use super::guards::Guards;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{
        ClosureInputs, ConstructorKind, DirectCall, EnumOp, EnumPayload, JitBody, JitInstruction,
        JitSlot, NativeEffect, ScalarTerminator,
    },
};
use std::collections::BTreeMap;

/// The complete effect and its local branch proofs share a binding lifetime.
#[derive(Default)]
pub struct Summary {
    // Without a binding, any unresolved callback requires Runtime.
    required: Requirements,
    /// Exact definitions supplied by generated closure constructors.
    pub closures: Closures,
    pub guards: Guards,
    /// Immediate constructors keyed by returned SSA definition, only
    /// when every normal exit has an exact ordinal.
    pub returned_variants: BTreeMap<u32, Variant>,
}

/// A normal exit whose tag and optional scalar input are known by
/// construction. The input identifies a definition in the callee.
#[derive(Clone, Copy)]
pub struct Variant {
    pub tag: u16,
    pub payload: Option<u32>,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Requirements {
    unconditional: NativeEffect,
    callbacks: bool,
}

impl Summary {
    /// Effect without caller-specific knowledge of closure arguments.
    pub fn effect(&self) -> NativeEffect {
        if self.required.callbacks {
            NativeEffect::Runtime
        } else {
            self.required.unconditional
        }
    }
}

/// Generated bodies known from exact reference definitions in one
/// invocation. Never keep a receiver address or a captured value.
#[derive(Default)]
pub struct Closures(BTreeMap<u32, Closure>);

#[derive(Clone, Copy)]
struct Closure {
    target: usize,
    // Keep the definition in the expansion's outermost caller, even
    // when several forwarding bodies give it different local names.
    receiver: u32,
}

impl Closures {
    /// Start an ordered expansion if all unconditional effects allow it.
    /// Forward only explicit SSA arguments. A conditional expansion must
    /// still resolve every dispatch and admit each selected body.
    pub fn bind(
        &self,
        caller: &JitBody,
        site: &DirectCall,
        child: &JitBody,
        summary: &Summary,
    ) -> Option<Self> {
        if summary.required.unconditional == NativeEffect::Runtime {
            return None;
        }
        if !summary.required.callbacks {
            return Some(Self::default());
        }
        if self.0.is_empty() {
            return None;
        }
        let base = child.param_count + site.captures.map_or(0, |c| usize::from(c.refs));
        let mut inputs = BTreeMap::new();
        for (i, src) in site
            .args
            .deferred_roots(&caller.ssa.operands)
            .iter()
            .enumerate()
        {
            if let Some(&closure) = self.0.get(src) {
                inputs.insert((base + i) as u32, closure);
            }
        }
        (!inputs.is_empty()).then_some(Self(inputs))
    }

    /// A singleton list or matching signature alone proves nothing.
    /// Only a generated constructor in this installation pins a body.
    /// Return the arm and its capture layout bound to the outer receiver.
    pub fn select(&self, group: &[DirectCall]) -> Option<(usize, ClosureInputs)> {
        let local = group.first()?.captures?.receiver;
        let closure = self.0.get(&local)?;
        let arm = group
            .iter()
            .position(|site| site.target == closure.target)?;
        let inputs = ClosureInputs {
            receiver: closure.receiver,
            ..group[arm].captures?
        };
        Some((arm, inputs))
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
pub fn summarize(
    bodies: &[Option<JitBody>],
    cancel: &CancellationToken,
) -> Result<Image, Cancelled> {
    let mut summaries = Vec::with_capacity(bodies.len());
    let mut callers = vec![Vec::new(); bodies.len()];
    let mut work = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        cancel.check()?;
        let mut summary = Summary::default();
        if let Some(body) = body {
            summary.guards = Guards::derive(body, cancel)?;
            local(body, i, &mut summary, &mut callers, cancel)?;
        }
        if summary.effect() != NativeEffect::Local {
            work.push(i);
        }
        summaries.push(summary);
    }

    // Propagate increases only. Each effect can rise twice and the
    // callback requirement once, even in a recursive group. A cycle
    // alone does not imply a heap effect.
    while let Some(child) = work.pop() {
        cancel.check()?;
        for &caller in &callers[child] {
            cancel.check()?;
            let inherited = summaries[child].required;
            let parent = &mut summaries[caller].required;
            let old = *parent;
            parent.unconditional = parent.unconditional.max(inherited.unconditional);
            parent.callbacks |= inherited.callbacks;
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
    required.unconditional = NativeEffect::Local;
    let mut constructors = BTreeMap::new();
    for block in &body.blocks {
        cancel.check()?;
        if EXECUTION_CANCELLATION && block.terminator.is_latch() {
            required.unconditional = NativeEffect::Runtime;
            return Ok(());
        }
        for op in &block.instructions {
            cancel.check()?;
            if let Some((dst, variant)) = immediate(body, op) {
                constructors.insert(dst, variant);
            }
            // Installation admits only generated entries for this allocation.
            // Named function values keep their ordinary selection semantics.
            if let JitInstruction::Allocate(plan) = op
                && let ConstructorKind::Closure(wire) = plan.site.kind
            {
                let receiver = plan.site.dst;
                summary.closures.0.insert(
                    receiver,
                    Closure {
                        target: wire.index(),
                        receiver,
                    },
                );
            }
            if required.unconditional == NativeEffect::Runtime {
                continue;
            }
            if let JitInstruction::Direct(site) = op
                && !EXECUTION_CANCELLATION
                && site.captures.is_none()
                && let Some(edges) = callers.get_mut(site.target)
            {
                edges.push(caller);
            } else if matches!(op, JitInstruction::Dispatch(_)) && !EXECUTION_CANCELLATION {
                required.callbacks = true;
            } else {
                required.unconditional = required.unconditional.max(summary.guards.effect(op));
            }
        }
    }
    if !constructors.is_empty() {
        for block in &body.blocks {
            cancel.check()?;
            if let ScalarTerminator::Return {
                value: JitSlot::Root(src),
                ..
            } = block.terminator
            {
                let Some(&variant) = constructors.get(&src) else {
                    summary.returned_variants.clear();
                    break;
                };
                summary.returned_variants.insert(src, variant);
            }
        }
    }
    Ok(())
}

fn immediate(body: &JitBody, op: &JitInstruction) -> Option<(u32, Variant)> {
    let JitInstruction::Enum {
        dst,
        operation: EnumOp::Construct { tag, payload },
        ..
    } = *op
    else {
        return None;
    };
    let payload = match payload {
        EnumPayload::Empty => None,
        EnumPayload::Scalar(snapshot) => Some(*body.ssa.operands.get(snapshot.first as usize)?),
        EnumPayload::Root(_) => return None,
    };
    Some((dst, Variant { tag, payload }))
}
