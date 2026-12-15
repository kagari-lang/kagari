//! Map product-local summaries to the checked caller windows. The
//! original call remains the only fallback, including for a getter miss.
use super::{DISPATCH_LIMIT, Projection, managed::Layouts, scalar_type};
use crate::{
    program::{CompactTarget, CompactVTable, SlotBank},
    verify::{
        ReferenceFact,
        inline::terminal_store,
        operands::{Outgoing, Slot},
    },
    word::{Opcode, Operands},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    inline::ScalarExpr,
    jit::{
        BankArgs, CallArgs, CallSite, CallTarget, ClosureInputs, DirectCall, FieldLayout,
        FieldShape, InlineArgs, InlineBody, InlineCall, JitCapacity, JitInstruction, Prefix,
        Transfer,
    },
};
use kagari_types::ty::TyKind;

#[derive(Clone, Copy)]
struct Target {
    function: FunctionRef,
    prefix: Prefix,
}

/// Expansion copies work. A surviving machine edge shares the callee
/// and spends neither expansion work nor dynamic dispatch alternatives.
pub(super) struct Budget {
    expansion: usize,
    dispatch: usize,
}

impl Budget {
    pub(super) fn new() -> Self {
        Self {
            expansion: 128,
            dispatch: DISPATCH_LIMIT,
        }
    }
}

/// A scalar copy group is an operand fact shared by expansion and
/// private-call planning. Its availability does not select a target.
#[derive(Clone, Copy)]
struct Site<'a> {
    index: usize,
    call: CallSite,
    block: &'a [JitInstruction],
    adjacent: Option<[u16; InlineCall::MAX_ARGS]>,
}

impl Projection<'_> {
    pub(super) fn plan_call(
        &self,
        index: usize,
        call: CallSite,
        block: &[JitInstruction],
        budget: &mut Budget,
    ) -> (JitInstruction, usize) {
        let adjacent = match call.args {
            CallArgs::Snapshot {
                inputs,
                count,
                self_tail: false,
            } => self.adjacent(block, inputs.base, count.into()),
            _ => None,
        };
        let site = Site {
            index,
            call,
            block,
            adjacent,
        };
        if let Some(site) = self.inline_call(site, &mut budget.expansion) {
            let deferred = match &site.args {
                InlineArgs::Snapshot { count, .. } => usize::from(*count),
                InlineArgs::Banks(args) => args.sources.len(),
            };
            let constructor = if matches!(site.body, InlineBody::Fresh { .. }) {
                2
            } else {
                0
            };
            (
                JitInstruction::Inline(Box::new(site)),
                deferred + constructor,
            )
        } else if let Some(direct) = self.direct_call(site, None) {
            let count = direct.sources.len();
            (JitInstruction::Direct(Box::new(direct)), count)
        } else if budget.dispatch > 0
            && !self.targets.closures.is_empty()
            && let Some(group) = self.dispatch(site, budget.dispatch)
        {
            budget.dispatch -= group.len();
            let count = group[0].sources.len();
            (JitInstruction::Dispatch(group), count)
        } else {
            (JitInstruction::Call(call), 0)
        }
    }

    fn dispatch(&self, site: Site<'_>, remaining: usize) -> Option<Box<[DirectCall]>> {
        let CallTarget::Closure(receiver) = site.call.target else {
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
            .filter_map(|&id| self.direct_call(site, Some(id)))
            .collect();
        (!group.is_empty()).then(|| group.into_boxed_slice())
    }

    fn direct_call(&self, site: Site<'_>, candidate: Option<u32>) -> Option<DirectCall> {
        let Site {
            index,
            call,
            block,
            adjacent,
        } = site;
        if EXECUTION_CANCELLATION
            || !cfg!(all(target_pointer_width = "64", target_endian = "little"))
        {
            return None;
        }
        let (ref_base, scalar_base, snapshot) = match call.args {
            CallArgs::Banks { refs, scalars } => (refs, scalars, None),
            CallArgs::Snapshot {
                inputs,
                self_tail: false,
                ..
            } => (0, self.slots.len() as u32 + inputs.base, Some(inputs)),
            CallArgs::Snapshot {
                self_tail: true, ..
            } => return None,
        };
        let (target, captures) = match call.target {
            CallTarget::Current(target) => (target, None),
            CallTarget::Closure(receiver) if snapshot.is_none() => {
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
                    dispatch_tag: 0,
                };
                (target, Some(captures))
            }
            _ => return None,
        };
        let caller = self.program.function(self.id)?;
        let id = FunctionRef::new(target as usize);
        let callee = self.program.function(id)?;
        // A machine edge shares one compiled target. Expansion and tier
        // selection charge the actual projected work at their own boundaries.
        let ref_count = callee.refs.len() + usize::from(callee.max_out_refs);
        let scalar_count = callee.scalars.len() + usize::from(callee.max_out_scalars);
        if callee.is_async || scalar_count > DirectCall::SCALAR_STAGE {
            return None;
        }
        let first_out = caller.refs.len() as u32;
        let [refs, scalars] = self.flow.operands.counts(index)?;
        let (r, rend) = placement(refs, ref_base, first_out, ref_count as u32)?;
        let (s, send) = placement(
            scalars,
            scalar_base,
            self.slots.len() as u32,
            scalar_count as u32,
        )?;
        JitCapacity::demand(1, 1, [rend, send])?;
        let bases = [r, s];
        let sources = match snapshot {
            Some(_) => {
                adjacent.map(|slots| slots[..scalars].iter().copied().map(u32::from).collect())
            }
            None => defer(block, bases, [refs, scalars]),
        }
        .unwrap_or_default();
        if captures.is_some() && sources.len() != refs + scalars {
            return None;
        }
        Some(DirectCall {
            captures,
            sources,
            pc: call.pc,
            target: target as usize,
            result: call.result,
            snapshot,
            bases,
            params: [refs.try_into().ok()?, scalars.try_into().ok()?],
            ends: [rend, send],
            consumed: [
                rend - u32::from(callee.max_out_refs),
                send - u32::from(callee.max_out_scalars),
            ],
            extents: [ref_count.try_into().ok()?, scalar_count.try_into().ok()?],
        })
    }

    fn inline_call(&self, site: Site<'_>, budget: &mut usize) -> Option<InlineCall> {
        let Site {
            index,
            call,
            block,
            adjacent,
        } = site;
        if *budget == 0 {
            return None;
        }
        let result = call.scalar_result();
        if matches!(
            call.args,
            CallArgs::Snapshot {
                self_tail: true,
                ..
            }
        ) || (matches!(call.args, CallArgs::Snapshot { .. }) && result.is_none())
        {
            return None;
        }
        let site = self.select_call(index, call.target, |target| {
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
            let (args, slots) = match call.args {
                CallArgs::Snapshot { inputs, count, .. } => {
                    if ends[0] != 0 {
                        return None;
                    }
                    let args = InlineArgs::Snapshot {
                        sources: adjacent?,
                        count: count as u8,
                    };
                    (args, inputs.base.checked_add(ends[1])?)
                }
                CallArgs::Banks { refs, scalars } => {
                    self.bank_args(index, [refs, scalars], target, ends, block)?
                }
            };
            let body = self
                .forward_getter(index, &body, &args, block)
                .unwrap_or(body);
            Some(InlineCall {
                pc: call.pc.try_into().ok()?,
                target: call.target,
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

    /// A scalar getter can reuse the previous producer only through an
    /// uninterrupted, reconstructible copy of this exact receiver.
    fn forward_getter(
        &self,
        index: usize,
        body: &InlineBody,
        args: &InlineArgs,
        block: &[JitInstruction],
    ) -> Option<InlineBody> {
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
        let before = &block[..block.len().checked_sub(args.sources.len())?];
        if let Some(src) = stored_scalar(before.last()?, root, layout) {
            return Some(InlineBody::Forward { src, result });
        }

        // A one-word direct root map proves the removed suffix is exactly
        // CopyRoot. Only a scalar-only constructor can skip storage checks.
        if receiver != 0
            || args.sources.len() != 1
            || layout.shape != FieldShape::Struct
            || layout.refs != 0
        {
            return None;
        }
        let [
            ..,
            JitInstruction::StageBank { dst: stage, src },
            JitInstruction::Construct {
                pc,
                requires_host_check: false,
            },
        ] = before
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
            || self.program.reference_fact(self.id, *pc as u32) != Some(ReferenceFact::Outgoing)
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
        let start = self.program.flow(function).operations(0).start;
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
        binding: CallTarget,
        plan: impl Fn(Target) -> Option<InlineCall>,
    ) -> Option<InlineCall> {
        match binding {
            CallTarget::Current(target) => plan(Target {
                function: FunctionRef::new(target as usize),
                prefix: Prefix::None,
            }),
            CallTarget::Closure(receiver) => {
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
            CallTarget::Interface { receiver, contract } => {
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
        [ref_base, scalar_base]: [u32; 2],
        target: Target,
        ends: [u32; 2],
        block: &[JitInstruction],
    ) -> Option<(InlineArgs, u32)> {
        if !cfg!(all(target_pointer_width = "64", target_endian = "little")) {
            return None;
        }
        let caller = self.program.function(self.id)?;
        let callee = self.program.function(target.function)?;
        let [refs, scalars] = self.flow.operands.counts(index)?;
        let prefix = target.prefix;
        let captured = match prefix {
            Prefix::None => 0,
            Prefix::Closure { scalars, .. } => usize::from(scalars),
            Prefix::Interface { scalar, .. } => usize::from(scalar),
        };
        let first_out = caller.refs.len() as u32;
        let (_, ref_end) = placement(refs, ref_base, first_out, ends[0])?;
        let (_, slots) = placement(scalars, scalar_base, self.slots.len() as u32, ends[1])?;
        if scalars + captured > InlineCall::MAX_ARGS {
            return None;
        }
        let types = callee
            .scalars
            .get(..scalars + captured)?
            .iter()
            .map(|slot| scalar_type(slot.semantic_type()))
            .collect::<Option<Box<[_]>>>()?;
        let sources = defer(block, [ref_base, scalar_base], [refs, scalars]).unwrap_or_default();
        let args = BankArgs {
            root_sources: if sources.is_empty() { 0 } else { refs as u8 },
            sources,
            prefix,
            types,
            refs: ref_end.try_into().ok()?,
            scalar_base,
            ref_base,
        };
        Some((InlineArgs::Banks(Box::new(args)), slots))
    }
}

/// A user window with no arguments starts at the first outgoing word,
/// even when the callee has a hidden prefix. The end is relative to that
/// same caller boundary. Keep the original bases for replay of banked calls.
fn placement(users: usize, wire: u32, locals: u32, extent: u32) -> Option<(u32, u32)> {
    let base = if users == 0 { locals } else { wire };
    let end = base.checked_sub(locals)?.checked_add(extent)?;
    Some((base, end))
}

impl Projection<'_> {
    /// A branch into a later move splits this block. Deferral is valid
    /// when the suffix supplies the whole window with no duplicate or
    /// intervening write. Declaration order need not match move order.
    fn adjacent(
        &self,
        block: &[JitInstruction],
        base: u32,
        count: usize,
    ) -> Option<[u16; InlineCall::MAX_ARGS]> {
        let mut sources = [0; InlineCall::MAX_ARGS];
        let inputs = sources.get_mut(..count)?;
        inputs.fill(u16::MAX);
        for stage in &block[block.len().checked_sub(count)?..] {
            let JitInstruction::Stage { value, src, .. } = *stage else {
                return None;
            };
            let Outgoing::Move(Slot::Scalar(offset)) =
                self.flow.operands.operations[value].outgoing
            else {
                return None;
            };
            let source = inputs.get_mut(u32::from(offset).checked_sub(base)? as usize)?;
            if *source != u16::MAX {
                return None;
            }
            *source = src.try_into().ok()?;
        }
        Some(sources)
    }
}

/// Keep the local sources with the projected call for exact replay.
fn defer(block: &[JitInstruction], bases: [u32; 2], counts: [usize; 2]) -> Option<Box<[u32]>> {
    let mut scratch = [0; InlineCall::MAX_ARGS];
    JitInstruction::copied_inputs(block, bases, counts, &mut scratch).map(Into::into)
}

/// Admission still covers both calls and their resource demands. On a fast getter
/// the adopted image is current, so even a slow setter has performed the
/// very same write. No instruction can intervene or change either local.
fn stored_scalar(previous: &JitInstruction, root: u32, layout: FieldLayout) -> Option<u32> {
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
    Some(src)
}

fn direct_sources(args: &InlineArgs) -> Option<&BankArgs> {
    match args {
        InlineArgs::Banks(args) if args.prefix == Prefix::None && args.root_sources != 0 => {
            Some(args)
        }
        _ => None,
    }
}
