//! Effect bounds of complete expansions in one installed image.
use super::{graph::Graph, guards::Guards};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{
        EnumOp, EnumPayload, InstalledOp, JitBody, JitInstruction, JitSlot, NativeEffect,
        ScalarTerminator, Transfer,
    },
    layout::storage::PackedEnum,
};
use std::{collections::BTreeMap, sync::Arc};

/// The complete effect and its local branch proofs share a binding lifetime.
#[derive(Default)]
pub struct Summary {
    required: NativeEffect,
    pub guards: Arc<Guards>,
    /// Join parameters consumed as packed codes, with an immediate
    /// constructor on every edge. The original roots remain authoritative.
    pub packed_joins: BTreeMap<u32, PackedEnum>,
    /// Immediate tags keyed by returned SSA definition, only when every
    /// normal exit has an exact ordinal. Payloads can be computed ranks,
    /// so the emitting backend supplies the bits of the actual result.
    pub returned_variants: BTreeMap<u32, u16>,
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
    let mut constructors = BTreeMap::new();
    let mut packed = BTreeMap::new();
    for block in &body.blocks {
        cancel.check()?;
        if EXECUTION_CANCELLATION && block.terminator.is_latch() {
            *required = NativeEffect::Runtime;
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
            if *required == NativeEffect::Runtime {
                continue;
            }
            if let JitInstruction::Direct(site) = op
                && !EXECUTION_CANCELLATION
                && site.captures.is_none()
                && let Some(edges) = callers.get_mut(site.target)
            {
                edges.push(caller);
            } else if EXECUTION_CANCELLATION && matches!(op, JitInstruction::Poll { .. }) {
                *required = NativeEffect::Runtime;
            } else {
                *required = (*required).max(summary.guards.effect(op));
            }
        }
    }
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
