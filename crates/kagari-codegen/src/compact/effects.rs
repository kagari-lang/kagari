//! Effect bounds of complete expansions in one installed image.
use super::{graph::Graph, guards::Guards};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{
        CallSite, CallTarget, ClosureInputs, ConstructorKind, DirectCall, EnumOp, EnumPayload,
        InstalledOp, JitBody, JitInstruction, JitSlot, NativeEffect, ScalarTerminator, Transfer,
    },
    layout::storage::PackedEnum,
};
use std::{collections::BTreeMap, sync::Arc};

/// The complete effect and its local branch proofs share a binding lifetime.
#[derive(Default)]
pub struct Summary {
    // Without a binding, any unresolved callback requires Runtime.
    required: Requirements,
    /// Exact definitions supplied by generated closure constructors.
    pub closures: Closures,
    pub guards: Arc<Guards>,
    /// Join parameters consumed as packed codes, with an immediate
    /// constructor on every edge. The original roots remain authoritative.
    pub packed_joins: BTreeMap<u32, PackedEnum>,
    /// Immediate tags keyed by returned SSA definition, only when every
    /// normal exit has an exact ordinal. Payloads can be computed ranks,
    /// so the emitting backend supplies the bits of the actual result.
    pub returned_variants: BTreeMap<u32, u16>,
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
    inputs: ClosureInputs,
}

// Dispatch arms share the verified call. Their targets and tags are
// speculation for unbound calls, never evidence of an exact receiver.
fn callback(op: &JitInstruction) -> Option<CallSite> {
    match op {
        JitInstruction::Call(
            site @ CallSite {
                target: CallTarget::Closure(_),
                self_tail: false,
                ..
            },
        ) => Some(*site),
        JitInstruction::Dispatch(group) => Some(group.call),
        _ => None,
    }
}

impl Closures {
    // CopyRoot preserves identity but changes the physical home. Only
    // follow exact SSA copies. A join or a load can change the selected
    // body, even if the prediction group currently has one member.
    fn follow_copies(
        &mut self,
        copies: Vec<(u32, u32)>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        if copies.is_empty() || self.0.is_empty() {
            return Ok(());
        }
        let mut uses = BTreeMap::<u32, Vec<u32>>::new();
        for (src, dst) in copies {
            cancel.check()?;
            uses.entry(src).or_default().push(dst);
        }
        let mut work: Vec<_> = self.0.values().copied().collect();
        while let Some(closure) = work.pop() {
            cancel.check()?;
            let Some(dests) = uses.remove(&closure.inputs.receiver) else {
                continue;
            };
            for dst in dests {
                cancel.check()?;
                // The original constructor slot may have been reused.
                // Read the actual argument, including all live captures.
                let mut alias = closure;
                alias.inputs.receiver = dst;
                self.0.insert(dst, alias);
                work.push(alias);
            }
        }
        Ok(())
    }

    /// Whether at least one SSA definition pins a generated body.
    fn has_bindings(&self) -> bool {
        !self.0.is_empty()
    }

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
        if !site.args.deferred || !self.has_bindings() {
            return None;
        }
        let mut inputs = BTreeMap::new();
        for (input, src) in site.forwarded_roots(caller, child) {
            if let Some(&closure) = self.0.get(&src) {
                inputs.insert(input, closure);
            }
        }
        (!inputs.is_empty()).then_some(Self(inputs))
    }

    /// Resolve a callback for a complete expansion, independent of the
    /// dynamic target budget. Only the capture receiver refers to the
    /// outer caller. Arguments, result and origin stay in the inner body.
    pub fn select(&self, op: &JitInstruction) -> Option<DirectCall> {
        let site = callback(op)?;
        let CallTarget::Closure(local) = site.target else {
            return None;
        };
        let closure = self.0.get(&local)?;
        Some(DirectCall {
            slot: None,
            scalar_receiver: false,
            captures: Some(closure.inputs),
            pc: site.pc as usize,
            target: closure.target,
            result: site.result,
            args: site.args,
        })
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
    let mut packed = BTreeMap::new();
    let mut copies = Vec::new();
    for block in &body.blocks {
        cancel.check()?;
        if EXECUTION_CANCELLATION && block.terminator.is_latch() {
            required.unconditional = NativeEffect::Runtime;
            return Ok(());
        }
        for op in &block.instructions {
            cancel.check()?;
            if let JitInstruction::Enum {
                dst,
                operation: EnumOp::Construct { tag, payload },
                ..
            } = *op
                && !matches!(payload, EnumPayload::Root(_))
            {
                constructors.insert(dst, tag);
            }
            if !body.ssa.joins.is_empty()
                && let Some((src, layout)) = packed_input(op, &body.ssa.operands)
            {
                packed.insert(src, layout);
            }
            if let JitInstruction::CopyRoot { src, dst } = op {
                copies.push((*src, *dst));
            }
            // A generated body is pinned even when its tail is too large
            // for a native reservation. Named values never pin a body.
            let constructor = match op {
                JitInstruction::Allocate(plan) => Some(&plan.site),
                JitInstruction::Construct(site) => Some(site),
                _ => None,
            };
            if let Some(site) = constructor
                && let ConstructorKind::Closure(wire) = site.kind
            {
                let receiver = site.dst;
                summary.closures.0.insert(
                    receiver,
                    Closure {
                        target: wire.index(),
                        inputs: ClosureInputs {
                            receiver,
                            refs: site.args.roots,
                            scalars: site.args.scalars.count,
                            dispatch_tag: 0,
                        },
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
            } else if !EXECUTION_CANCELLATION && callback(op).is_some() {
                required.callbacks = true;
            } else {
                required.unconditional = required.unconditional.max(summary.guards.effect(op));
            }
        }
    }
    summary.closures.follow_copies(copies, cancel)?;
    if !packed.is_empty() && !constructors.is_empty() {
        for (id, inputs) in body.ssa.joins.iter().flat_map(|join| join.columns()) {
            cancel.check()?;
            let Some(&layout) = packed.get(&id) else {
                continue;
            };
            let mut known = true;
            for input in inputs {
                cancel.check()?;
                if !constructors.contains_key(input) {
                    known = false;
                    break;
                }
            }
            if known {
                summary.packed_joins.insert(id, layout);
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

// An actual staged input is a separate snapshot, so it cannot be
// replaced with the original local at the later consuming operation.
fn packed_input(op: &JitInstruction, operands: &[u32]) -> Option<(u32, PackedEnum)> {
    match *op {
        JitInstruction::Array {
            storage,
            transfer: Transfer::WriteRoot(src),
            ..
        } => Some((src, storage.packed()?)),
        JitInstruction::Primitive {
            kind: InstalledOp::WritePacked(layout),
            args,
            ..
        } => Some((*args.deferred_roots(operands).get(1)?, layout)),
        JitInstruction::Enum {
            operation:
                EnumOp::Construct {
                    payload: EnumPayload::Nested { args, child },
                    ..
                },
            ..
        } => Some((*args.deferred_roots(operands).first()?, child)),
        _ => None,
    }
}
