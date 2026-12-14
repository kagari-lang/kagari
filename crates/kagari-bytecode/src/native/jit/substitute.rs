//! Map product-local summaries to the checked caller windows. The
//! original call remains the only fallback, including for a getter miss.
use super::{CallPolicy, DISPATCH_LIMIT, Projection, managed::Layouts, scalar_type};
use crate::{
    program::{CompactTarget, CompactVTable, SlotBank},
    verify::{ConstructorUse, inline::terminal_store},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    inline::ScalarExpr,
    jit::{
        BankArgs, ClosureInputs, DirectCall, FieldShape, InlineArgs, InlineBody, InlineCall,
        JitCapacity, JitInstruction, Prefix, Transfer,
    },
};
use kagari_types::ty::TyKind;

#[derive(Clone, Copy)]
struct Target {
    function: FunctionRef,
    prefix: Prefix,
}

impl Projection<'_> {
    pub(super) fn dispatch(
        &self,
        index: usize,
        op: &JitInstruction,
        block: &[JitInstruction],
        remaining: usize,
    ) -> Option<Box<[DirectCall]>> {
        let Operands::CallClosure { receiver, .. } = self.code[index].operands else {
            return None;
        };
        let ty = self.program.function(self.id)?.refs[receiver as usize].semantic_type();
        let TyKind::Function { params, result } = ty.kind() else {
            return None;
        };
        if params.len() > InlineCall::MAX_ARGS {
            return None;
        }
        let ids = self
            .targets
            .closures
            .get(&(params.as_slice(), result.as_ref()))?;
        if ids.len() > remaining {
            return None;
        }
        let group: Vec<_> = ids
            .iter()
            .filter_map(|&id| self.direct_call(index, op, block, Some(id)))
            .collect();
        (!group.is_empty()).then(|| group.into_boxed_slice())
    }

    pub(super) fn direct_call(
        &self,
        index: usize,
        op: &JitInstruction,
        block: &[JitInstruction],
        candidate: Option<u32>,
    ) -> Option<DirectCall> {
        if self.calls == CallPolicy::Canonical
            || EXECUTION_CANCELLATION
            || !cfg!(all(target_pointer_width = "64", target_endian = "little"))
        {
            return None;
        }
        let (pc, scalar_result, snapshot) = match *op {
            JitInstruction::CallWithBanks { pc, scalar_result } => (pc, scalar_result, None),
            JitInstruction::Call {
                pc,
                result,
                arg_base,
                arg_count,
                self_tail: false,
            } => (pc, result, Some((arg_base, arg_count))),
            _ => return None,
        };
        let (target, ref_base, scalar_base, result, captures) = match self.code[index].operands {
            Operands::CallDirect {
                target,
                ref_base,
                scalar_base,
                result,
            } if self.code[index].opcode == Opcode::CallDirect => {
                (target, ref_base, scalar_base, result, None)
            }
            Operands::CallClosure {
                receiver,
                ref_base,
                scalar_base,
                result,
            } if snapshot.is_none() => {
                let target = if let Some(id) = candidate {
                    id
                } else {
                    let Operands::MakeClosure { target, .. } = self.receiver_origin(index)? else {
                        return None;
                    };
                    target
                };
                let entry = self
                    .program
                    .closure_entry(FunctionRef::new(target as usize))?;
                let (refs, scalars) = entry.capture_counts();
                let captures = ClosureInputs {
                    receiver,
                    refs: refs.try_into().ok()?,
                    scalars: scalars.try_into().ok()?,
                };
                (target, ref_base, scalar_base, result, Some(captures))
            }
            _ => return None,
        };
        let caller = self.program.function(self.id)?;
        let id = FunctionRef::new(target as usize);
        let callee = self.program.function(id)?;
        let code = self.program.instructions(id)?;
        let ref_count = callee.refs.len() + usize::from(callee.max_out_refs);
        let scalar_count = callee.scalars.len() + usize::from(callee.max_out_scalars);
        if callee.is_async
            || code.len() > 128
            || caller.max_out_refs > 16
            || ref_count > DirectCall::BANK_LIMIT
            || scalar_count > DirectCall::BANK_LIMIT
        {
            return None;
        }
        let mut terminals = Vec::new();
        for op in code {
            let returned = match (result, op.opcode, op.operands) {
                (ResultSlot::Ref(_), Opcode::ReturnRef, Operands::A { a }) => Some(a),
                (ResultSlot::Scalar(_), Opcode::ReturnScalar, _)
                | (ResultSlot::Unit, Opcode::ReturnUnit, _) => None,
                (_, Opcode::ReturnRef | Opcode::ReturnScalar | Opcode::ReturnUnit, _) => {
                    return None;
                }
                _ => continue,
            };
            if terminals.len() == 4 {
                return None;
            }
            terminals.push((op.start_pc as u32, returned));
        }
        if terminals.is_empty() {
            return None;
        }
        let root_result = if let ResultSlot::Ref(dst) = result {
            Some(dst)
        } else {
            None
        };
        let first_out = caller.refs.len() as u32;
        let (refs, scalars) = callee.param_counts();
        if snapshot.is_some_and(|(_, count)| refs != 0 || scalars != count) {
            return None;
        }
        let placed = |n: usize, wire: u32, start: u32, extent: usize| {
            let base = if n == 0 { start } else { wire };
            Some((base, base.checked_sub(start)?.checked_add(extent as u32)?))
        };
        let (r, rend) = placed(refs, ref_base, first_out, ref_count)?;
        let (s, send) = placed(scalars, scalar_base, self.scalar_locals, scalar_count)?;
        JitCapacity::demand(1, 1, [rend, send])?;
        let bases = [r, s];
        let sources = defer(
            block,
            bases,
            [refs, scalars],
            snapshot.map(|(offset, _)| offset),
        )
        .unwrap_or_default();
        if captures.is_some() && sources.len() != refs + scalars {
            return None;
        }
        Some(DirectCall {
            captures,
            sources,
            pc,
            target: target as usize,
            result: scalar_result,
            root_result,
            snapshot: snapshot.map(|(offset, _)| offset),
            terminals: terminals.into(),
            bases,
            params: [refs as u8, scalars as u8],
            ends: [rend, send],
            consumed: [
                rend - u32::from(callee.max_out_refs),
                send - u32::from(callee.max_out_scalars),
            ],
            extents: [ref_count as u8, scalar_count as u8],
            first_out,
            clear: caller.max_out_refs as u8,
        })
    }

    pub(super) fn inline_call(
        &self,
        index: usize,
        instruction: &JitInstruction,
        block: &[JitInstruction],
        budget: &mut usize,
    ) -> Option<InlineCall> {
        if self.calls == CallPolicy::Canonical || *budget == 0 {
            return None;
        }
        let (pc, result) = match *instruction {
            JitInstruction::Call {
                pc,
                result: Some(result),
                self_tail: false,
                ..
            } => (pc, Some(result)),
            JitInstruction::CallWithBanks { pc, scalar_result } => (pc, scalar_result),
            _ => return None,
        };
        let site = self.select_call(index, |target| {
            let (body, depth, ends) = self.body_at(target, result)?;
            // A direct scalar leaf has exactly one call poll and no visible
            // effects before its result. Flattened calls lose their inner PCs.
            if EXECUTION_CANCELLATION
                && (depth != 1
                    || target.prefix != Prefix::None
                    || !matches!(body, InlineBody::Scalar { .. }))
            {
                return None;
            }
            let (args, slots) = match *instruction {
                JitInstruction::Call {
                    arg_base,
                    arg_count,
                    ..
                } => {
                    if ends[0] != 0 {
                        return None;
                    }
                    let args = snapshot(block, arg_base, arg_count)?;
                    (args, arg_base.checked_add(ends[1])?)
                }
                _ => self.bank_args(index, target, ends, block)?,
            };
            let body = forward(&body, &args, block)
                .or_else(|| self.fresh(index, &body, &args, block))
                .unwrap_or(body);
            Some(InlineCall {
                pc: pc.try_into().ok()?,
                args,
                depth: depth.try_into().ok()?,
                slots: slots.try_into().ok()?,
                body,
            })
        })?;
        let cost = match &site.body {
            InlineBody::Scalar {
                value: ScalarExpr::Compute { steps, .. },
                ..
            } => steps.len(),
            _ => 1,
        };
        *budget = budget.checked_sub(cost)?;
        Some(site)
    }

    /// The sealed direct call proves exact receiver identity and
    /// layout. Restrict to scalar tails so skipping construction never
    /// drops a storage check or hides an escaping edge.
    fn fresh(
        &self,
        index: usize,
        body: &InlineBody,
        args: &InlineArgs,
        block: &[JitInstruction],
    ) -> Option<InlineBody> {
        let InlineBody::Field {
            receiver: 0,
            layout,
            transfer: Transfer::ReadScalar(result),
        } = *body
        else {
            return None;
        };
        let args = direct_sources(args)?;
        let [root] = *args.sources else {
            return None;
        };
        if layout.shape != FieldShape::Struct
            || layout.refs != 0
            || self.code[index].opcode != Opcode::CallDirect
        {
            return None;
        }
        let [
            ..,
            JitInstruction::StageBank { dst: stage, src },
            JitInstruction::Effect { pc, .. },
            JitInstruction::CopyRoot { .. },
        ] = block
        else {
            return None;
        };
        let op = self.code[index.checked_sub(2)?];
        let Operands::Construct {
            scalar_base, dst, ..
        } = op.operands
        else {
            return None;
        };
        if op.opcode != Opcode::MakeStruct
            || op.start_pc != *pc
            || dst != root
            || *stage != scalar_base + u32::from(layout.ordinal)
            || self.program.constructor_use(self.id, *pc as u32) != Some(ConstructorUse::Outgoing)
        {
            return None;
        }
        Some(InlineBody::Fresh {
            pc: *pc as u32,
            stage: *stage,
            src: *src,
            root,
            result,
        })
    }

    fn body_at(&self, target: Target, result: Option<u32>) -> Option<(InlineBody, u32, [u32; 2])> {
        let function = target.function;
        if let Some(result) = result {
            let summary = self.program.inline_target(function)?;
            let body = if let ScalarExpr::Field { ordinal } = summary.value {
                self.field_body(function, ordinal, Some(result))?
            } else {
                InlineBody::Scalar {
                    result,
                    value: summary.value.clone(),
                }
            };
            return Some((body, summary.depth, summary.ends));
        }
        let callee = self.program.function(function)?;
        if target.prefix != Prefix::None
            || callee.is_async
            || !terminal_store(self.program.instructions(function)?)
        {
            return None;
        }
        let ends = [
            callee.refs.len() as u32 + u32::from(callee.max_out_refs),
            callee.scalars.len() as u32 + u32::from(callee.max_out_scalars),
        ];
        Some((self.field_body(function, 0, None)?, 1, ends))
    }

    fn field_body(
        &self,
        function: FunctionRef,
        ordinal: u16,
        result: Option<u32>,
    ) -> Option<InlineBody> {
        let callee = self.program.function(function)?;
        let code = self.program.instructions(function)?;
        let entry = self
            .program
            .closure_entry(function)
            .map_or(0, |c| c.entry_pc());
        let start = code.partition_point(|op| op.start_pc < entry);
        let op = *code.get(start + usize::from(ordinal))?;
        let module = self.program.owner_module(function)?;
        let mut layouts = Layouts::new(module.index() as u32, self.program.layout(module), callee);
        let JitInstruction::Field {
            receiver,
            layout,
            transfer,
            ..
        } = layouts.project(op, self.cancel).ok()??
        else {
            return None;
        };
        let transfer = match (transfer, result) {
            (Transfer::ReadScalar(_), Some(dst)) => Transfer::ReadScalar(dst),
            (Transfer::WriteScalar(src), None) => Transfer::WriteScalar(src),
            _ => return None,
        };
        Some(InlineBody::Field {
            receiver,
            layout,
            transfer,
        })
    }

    fn receiver_origin(&self, index: usize) -> Option<Operands> {
        let sites = self.program.known_receivers();
        let key = (self.id.index(), index as u32);
        let pos = sites
            .binary_search_by_key(&key, |s| (s.function.index(), s.call))
            .ok()?;
        let origin = self.code[sites[pos].constructor as usize];
        Some(origin.operands)
    }

    fn select_call(
        &self,
        index: usize,
        plan: impl Fn(Target) -> Option<InlineCall>,
    ) -> Option<InlineCall> {
        let op = self.code[index];
        match (op.opcode, op.operands) {
            (Opcode::CallDirect, Operands::CallDirect { target, .. }) => plan(Target {
                function: FunctionRef::new(target as usize),
                prefix: Prefix::None,
            }),
            (Opcode::CallClosure, Operands::CallClosure { receiver, .. }) => {
                let Operands::MakeClosure { target, .. } = self.receiver_origin(index)? else {
                    return None;
                };
                let function = FunctionRef::new(target as usize);
                let (refs, scalars) = self.program.closure_entry(function)?.capture_counts();
                if refs != 0 {
                    return None;
                }
                plan(Target {
                    function,
                    prefix: Prefix::Closure {
                        receiver,
                        scalars: scalars.try_into().ok()?,
                    },
                })
            }
            (
                Opcode::CallInterface,
                Operands::CallInterface {
                    receiver, contract, ..
                },
            ) => {
                // Supertrait dispatch requires a view adjustment. Only the
                // exact source view indexes this producer's target array.
                let contract = self.program.interface_call(self.id, contract)?;
                let ty = self.program.function(self.id)?.refs[receiver as usize].semantic_type();
                if !matches!(ty.kind(), TyKind::Trait(view) if view == &contract.interface) {
                    return None;
                }
                let method = |table: &CompactVTable, bank| {
                    let CompactTarget::Function(function) =
                        *table.targets.get(contract.method_slot as usize)?
                    else {
                        return None;
                    };
                    plan(Target {
                        function,
                        prefix: Prefix::Interface {
                            receiver,
                            scalar: bank == SlotBank::Scalar,
                        },
                    })
                };
                if let Some(Operands::MakeInterface { table, bank, .. }) =
                    self.receiver_origin(index)
                {
                    return method(self.program.interface_vtable(self.id, table)?.0, bank);
                }
                // Linking requires a supplier for every inherited application.
                // Compare full plans so the common operation includes the
                // receiver bank, field layout, argument shifts and admission.
                let group = self.targets.interfaces.get(ty)?;
                if group.len() > DISPATCH_LIMIT {
                    return None;
                }
                let mut sites = group.iter().map(|&(table, bank)| method(table, bank));
                let first = sites.next()??;
                sites
                    .all(|site| site.as_ref() == Some(&first))
                    .then_some(first)
            }
            _ => None,
        }
    }

    fn bank_args(
        &self,
        index: usize,
        target: Target,
        ends: [u32; 2],
        block: &[JitInstruction],
    ) -> Option<(InlineArgs, u32)> {
        if !cfg!(all(target_pointer_width = "64", target_endian = "little")) {
            return None;
        }
        let caller = self.program.function(self.id)?;
        if caller.max_out_refs > 8 {
            return None;
        }
        let callee = self.program.function(target.function)?;
        let (ref_base, scalar_base) = match self.code[index].operands {
            Operands::CallDirect {
                ref_base,
                scalar_base,
                ..
            }
            | Operands::CallClosure {
                ref_base,
                scalar_base,
                ..
            }
            | Operands::CallInterface {
                ref_base,
                scalar_base,
                ..
            } => (ref_base, scalar_base),
            _ => return None,
        };
        let (mut refs, mut scalars) = callee.param_counts();
        let prefix = target.prefix;
        let captured = match prefix {
            Prefix::None => 0,
            Prefix::Closure { scalars, .. } => usize::from(scalars),
            Prefix::Interface { scalar, .. } => {
                if scalar {
                    scalars = scalars.checked_sub(1)?
                } else {
                    refs = refs.checked_sub(1)?
                }
                usize::from(scalar)
            }
        };
        let first_out = caller.refs.len() as u32;
        let demand = |users: usize, base: u32, locals: u32, extent: u32| {
            let offset = if users == 0 {
                0
            } else {
                base.checked_sub(locals)?
            };
            offset.checked_add(extent)
        };
        let ref_end = demand(refs, ref_base, first_out, ends[0])?;
        let slots = demand(scalars, scalar_base, self.scalar_locals, ends[1])?;
        if scalars + captured > InlineCall::MAX_ARGS {
            return None;
        }
        let types = callee
            .scalars
            .get(..scalars + captured)?
            .iter()
            .map(|slot| scalar_type(slot.semantic_type()))
            .collect::<Option<Box<[_]>>>()?;
        let sources =
            defer(block, [ref_base, scalar_base], [refs, scalars], None).unwrap_or_default();
        let args = BankArgs {
            root_sources: if sources.is_empty() { 0 } else { refs as u8 },
            sources,
            prefix,
            types,
            first_out,
            clear: caller.max_out_refs as u8,
            refs: ref_end.try_into().ok()?,
            scalar_base,
            ref_base,
        };
        Some((InlineArgs::Banks(Box::new(args)), slots))
    }
}

/// A branch into a later stage would have split this block.
fn snapshot(block: &[JitInstruction], base: u32, count: usize) -> Option<InlineArgs> {
    if count > InlineCall::MAX_ARGS {
        return None;
    }
    let mut sources = [0; InlineCall::MAX_ARGS];
    let stages = &block[block.len().checked_sub(count)?..];
    for (index, stage) in stages.iter().enumerate() {
        let JitInstruction::Stage { outgoing, src } = *stage else {
            return None;
        };
        if outgoing != base + index as u32 {
            return None;
        }
        sources[index] = src.try_into().ok()?;
    }
    Some(InlineArgs::Snapshot {
        sources,
        count: count as u8,
    })
}

/// Reorder only copies of live locals to distinct outgoing slots. Any
/// intervening operation, repeated destination or partial run keeps staging.
fn defer(
    block: &[JitInstruction],
    bases: [u32; 2],
    counts: [usize; 2],
    snapshot: Option<u32>,
) -> Option<Box<[u32]>> {
    let count = counts[0] + counts[1];
    if count == 0 || count > InlineCall::MAX_ARGS {
        return None;
    }
    let mut slots = [u32::MAX; InlineCall::MAX_ARGS];
    for op in &block[block.len().checked_sub(count)?..] {
        let (bank, dst, src) = match *op {
            JitInstruction::CopyRoot { dst, src } if snapshot.is_none() => (0, dst, src),
            JitInstruction::StageBank { dst, src } if snapshot.is_none() => (1, dst, src),
            JitInstruction::Stage { outgoing, src } if snapshot.is_some() => (1, outgoing, src),
            _ => return None,
        };
        let i = dst.checked_sub(snapshot.unwrap_or(bases[bank]))? as usize;
        if i >= counts[bank] {
            return None;
        }
        let slot = &mut slots[if bank == 0 { i } else { counts[0] + i }];
        if *slot != u32::MAX {
            return None;
        }
        *slot = src;
    }
    Some(slots[..count].into())
}

/// Admission still covers both calls and their resource demands. On a fast getter
/// the adopted image is current, so even a slow setter has performed the
/// very same write. No instruction can intervene or change either local.
fn forward(body: &InlineBody, args: &InlineArgs, block: &[JitInstruction]) -> Option<InlineBody> {
    let InlineBody::Field {
        receiver,
        layout,
        transfer: Transfer::ReadScalar(result),
    } = *body
    else {
        return None;
    };
    let args = direct_sources(args)?;
    let root = *args.sources.get(receiver as usize)?;
    let previous = block.get(block.len().checked_sub(args.sources.len() + 1)?)?;
    let src = match previous {
        JitInstruction::Field {
            receiver,
            layout: stored,
            transfer: Transfer::WriteScalar(src),
            ..
        } if *receiver == root && *stored == layout => *src,
        JitInstruction::Inline(setter) => {
            let InlineBody::Field {
                receiver,
                layout: stored,
                transfer: Transfer::WriteScalar(src),
            } = setter.body
            else {
                return None;
            };
            let args = direct_sources(&setter.args)?;
            if layout != stored || *args.sources.get(receiver as usize)? != root {
                return None;
            }
            *args
                .sources
                .get(usize::from(args.root_sources) + src as usize)?
        }
        _ => return None,
    };
    Some(InlineBody::Forward { src, result })
}

fn direct_sources(args: &InlineArgs) -> Option<&BankArgs> {
    match args {
        InlineArgs::Banks(args) if args.prefix == Prefix::None && args.root_sources != 0 => {
            Some(args)
        }
        _ => None,
    }
}
