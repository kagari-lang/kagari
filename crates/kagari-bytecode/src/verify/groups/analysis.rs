//! Connect parameter, result and operation nodes before assigning banks.

use super::{Components, EXTERNAL, Frame, Signature, Site};
use crate::{
    verify::{
        VerifiedCompactProgram,
        flow::VerifiedFlow,
        lifetimes,
        operands::{Outgoing, Slot},
        roots,
    },
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::DefinitionKind,
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
    layout::transport::ScalarPair,
};
use kagari_types::ty::{Ty, TyKind};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
};

pub(super) fn analyze(
    program: &VerifiedCompactProgram,
    named: &HashSet<FunctionRef>,
    graph: &mut Components,
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, Frame>, Cancelled> {
    let mut layouts = HashMap::new();
    for module in &program.program.modules {
        cancel.check()?;
        for layout in &module.enumerations {
            cancel.check()?;
            if let Some(pair) = ScalarPair::derive(layout, cancel)? {
                layouts.insert((&layout.declaration, layout.arguments.as_slice()), pair);
            }
        }
    }
    let mut frames = BTreeMap::new();
    if layouts.is_empty() {
        return Ok(frames);
    }
    let shape = |ty: &Ty| {
        let TyKind::Enum(nominal) = ty.kind() else {
            return None;
        };
        if !nominal.associated_types.is_empty() {
            return None;
        }
        layouts
            .get(&(&nominal.declaration, nominal.arguments.as_slice()))
            .copied()
    };
    let exports = &program.program.exports;
    let mut public = exports.entry.iter().collect::<HashSet<_>>();
    for ns in exports.namespaces.values() {
        cancel.check()?;
        for target in ns.functions.values() {
            cancel.check()?;
            public.insert(target);
        }
    }
    let mut signatures = vec![Signature::default(); program.program.functions.len()];
    for (index, body) in program.program.functions.iter().enumerate() {
        cancel.check()?;
        let id = FunctionRef::new(index);
        let mut shapes = Vec::new();
        let mut watches = BTreeMap::new();
        if !body.is_async {
            for (slot, ty) in body.refs.iter().enumerate() {
                cancel.check()?;
                if let SlotType::Value(ty) = ty
                    && let Some(pair) = shape(ty)
                {
                    if shapes.is_empty() {
                        shapes.resize(body.refs.len(), None);
                    }
                    shapes[slot] = Some(pair);
                }
            }
            if !shapes.is_empty() {
                for watch in &body.debug.locals {
                    cancel.check()?;
                    let slot = watch.slot as usize;
                    if watch.bank == SlotBank::Ref && shapes[slot].is_some() {
                        watches.entry(slot).or_insert_with(|| graph.node());
                    }
                }
            }
            // Only authored, non-exported ordinary functions have a closed
            // script ingress here. A named closure below also opens it.
            let key = &body.identity.declaration;
            if body.identity.generated.is_none()
                && key.kind() == Some(DefinitionKind::Function)
                && !public.contains(key)
                && !named.contains(&id)
            {
                let count = program.flow(id).inputs[0] as usize;
                let sig = &mut signatures[index];
                if count != 0 && !shapes.is_empty() && shapes[..count].iter().all(Option::is_some) {
                    sig.params = graph.node();
                }
                if let Some(pair) = shape(&body.signature.result) {
                    sig.result = graph.node();
                    sig.shape = Some(pair);
                }
            }
        }
        if !shapes.is_empty() || signatures[index].result != EXTERNAL {
            frames.insert(
                index,
                Frame {
                    signature: signatures[index],
                    shapes,
                    watches,
                    sites: BTreeMap::new(),
                },
            );
        }
    }
    for (index, code) in program.decoded.iter().enumerate() {
        cancel.check()?;
        let id = FunctionRef::new(index);
        let flow = program.flow(id);
        let frame = frames.get_mut(&index);
        discover(frame, flow, code, &signatures, graph, cancel)?;
    }
    Ok(frames)
}

// Callers without pair locals still constrain callee signatures, e.g.
// an unsupported async body or a closure constructor.
fn discover(
    mut frame: Option<&mut Frame>,
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    signatures: &[Signature],
    graph: &mut Components,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for block in 0..flow.len() {
        cancel.check()?;
        let range = flow.operations(block);
        let mut staged = flow.staged_entry(block) != 0;
        for i in range.clone() {
            cancel.check()?;
            let op = &flow.operands.operations[i];
            match code[i].operands {
                Operands::MakeClosure { target, .. } | Operands::MakeFuture { target, .. } => {
                    let sig = signatures[target as usize];
                    graph.join(sig.params, EXTERNAL);
                    graph.join(sig.result, EXTERNAL);
                }
                Operands::CallDirect { target, result, .. }
                    if matches!(op.outgoing, Outgoing::Consume { .. }) =>
                {
                    let sig = signatures[target as usize];
                    if let Some(f) = frame.as_deref_mut() {
                        if sig.params != EXTERNAL
                            && !f.stage(flow, code, range.start..i, sig.params, cancel)?
                        {
                            graph.join(sig.params, EXTERNAL);
                        }
                        if sig.result != EXTERNAL
                            && let ResultSlot::Ref(dst) = result
                        {
                            if f.eligible(dst) {
                                f.sites.entry(i).or_default().value = sig.result;
                            } else {
                                graph.join(sig.result, EXTERNAL);
                            }
                        }
                    } else {
                        graph.join(sig.params, EXTERNAL);
                        graph.join(sig.result, EXTERNAL);
                    }
                }
                _ => {
                    if let Some(f) = frame.as_deref_mut() {
                        f.local(flow, i, code[i].opcode, staged, graph);
                    }
                }
            }
            match op.outgoing {
                Outgoing::Move(Slot::Root(_)) => staged = true,
                Outgoing::Consume { .. } => staged = false,
                _ => {}
            }
        }
    }

    if let Some(f) = frame
        && (!f.sites.is_empty() || f.signature.params != EXTERNAL)
    {
        f.connect(flow, graph, cancel)?;
    }
    Ok(())
}

impl Frame {
    fn connect(
        &self,
        flow: &VerifiedFlow,
        graph: &mut Components,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        // A watch can span a merge or a slot reuse. Until the debugger
        // has PC-specific physical homes, every definition of a watched
        // slot must use the same representation, including ingress.
        if !self.watches.is_empty() {
            for (&slot, &watch) in &self.watches {
                cancel.check()?;
                if slot < flow.inputs[0] as usize {
                    graph.join(watch, self.signature.params);
                }
            }
            for block in 0..flow.len() {
                for i in flow.operations(block) {
                    cancel.check()?;
                    for slot in roots::writes(&flow.operands.operations[i]) {
                        if let Some(&watch) = self.watches.get(&slot) {
                            graph.join(
                                watch,
                                self.sites.get(&i).map_or(EXTERNAL, |site| site.value),
                            );
                        }
                    }
                }
            }
        }
        let relevant = self.shapes.iter().map(Option::is_some).collect::<Vec<_>>();
        lifetimes::connect(
            flow,
            graph,
            &relevant,
            |i| self.sites.get(&i).map_or(EXTERNAL, |site| site.value),
            |slot| {
                if slot < flow.inputs[0] as usize {
                    self.signature.params
                } else {
                    EXTERNAL
                }
            },
            cancel,
        )?;
        Ok(())
    }

    fn eligible(&self, slot: u32) -> bool {
        self.shapes.get(slot as usize).is_some_and(Option::is_some)
    }

    fn local(
        &mut self,
        flow: &VerifiedFlow,
        i: usize,
        opcode: Opcode,
        staged: bool,
        graph: &mut Components,
    ) {
        let op = &flow.operands.operations[i];
        let return_value = opcode == Opcode::ReturnRef;
        let supported = match opcode {
            Opcode::MoveRef
            | Opcode::TestEnumVariant
            | Opcode::EnumTag
            | Opcode::GetEnumPayloadScalar => true,
            Opcode::MakeEnum => !staged,
            Opcode::ReturnRef => self.signature.result != EXTERNAL,
            _ => false,
        };
        if !supported {
            return;
        }
        let mut refs = roots::reads(op).chain(roots::writes(op)).peekable();
        if refs.peek().is_none() || !refs.all(|slot| self.eligible(slot as u32)) {
            if return_value {
                graph.join(self.signature.result, EXTERNAL);
            }
            return;
        }
        let value = if return_value {
            self.signature.result
        } else {
            graph.node()
        };
        self.sites.entry(i).or_default().value = value;
    }

    // Each grouped argument consumes exactly one reaching stage in this
    // block. A split snapshot or intervening operation keeps the old ABI.
    fn stage(
        &mut self,
        flow: &VerifiedFlow,
        code: &[DecodedInstruction],
        block: Range<usize>,
        params: usize,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let call = block.end;
        let Outgoing::Consume { id, .. } = flow.operands.operations[call].outgoing else {
            return Ok(false);
        };
        let (window, _) = flow.operands.window(id);
        let [refs, scalars] = window.counts.map(usize::from);
        let Some(start) = call
            .checked_sub(refs + scalars)
            .filter(|&s| s >= block.start)
        else {
            return Ok(false);
        };
        let Operands::CallDirect {
            ref_base,
            scalar_base,
            ..
        } = code[call].operands
        else {
            unreachable!()
        };
        let mut seen = vec![false; refs + scalars];
        let mut moves = Vec::with_capacity(refs);
        let mut offset = 0;
        for (ordinal, inst) in code[start..call].iter().enumerate() {
            cancel.check()?;
            let Operands::Ab { a, b } = inst.operands else {
                return Ok(false);
            };
            let index = match inst.opcode {
                Opcode::MoveToOutRef
                    if self.eligible(b) && (a.wrapping_sub(ref_base) as usize) < refs =>
                {
                    let relative = (a - ref_base) as usize;
                    moves.push((ordinal + start, relative));
                    relative
                }
                Opcode::MoveToOutScalar if (a.wrapping_sub(scalar_base) as usize) < scalars => {
                    let Outgoing::Move(Slot::Scalar(slot)) =
                        flow.operands.operations[ordinal + start].outgoing
                    else {
                        return Ok(false);
                    };
                    let relative = (a - scalar_base) as usize;
                    offset = usize::from(slot) - relative;
                    refs + relative
                }
                _ => return Ok(false),
            };
            if seen[index] {
                return Ok(false);
            }
            seen[index] = true;
        }
        for (ordinal, relative) in moves {
            cancel.check()?;
            self.sites.insert(
                ordinal,
                Site {
                    value: params,
                    offset: offset + scalars + 2 * relative,
                    ..Default::default()
                },
            );
        }
        let site = self.sites.entry(call).or_default();
        site.arguments = params;
        site.offset = offset + scalars + 2 * refs;
        Ok(true)
    }
}
