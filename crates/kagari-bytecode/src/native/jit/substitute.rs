//! Map product-local summaries to the checked caller windows. The
//! original call remains the only fallback, including for a binding miss.
use super::{
    CallPolicy, DISPATCH_LIMIT, Projection, managed::Layouts, scalar_receiver, scalar_type,
};
use crate::{
    program::CompactTarget,
    verify::{Supplier, VerifiedCompactProgram, inline::InlineTarget},
    word::Operands,
};
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::SlotBank},
    ids::FunctionRef,
    inline::ScalarExpr,
    jit::{
        BankArgs, CallArgs, CallSite, CallTarget, ClosureInputs, DirectCall, FieldLayout,
        FieldShape, InlineArgs, InlineBody, InlineCall, JitInstruction, JitSlot, Prefix, Transfer,
    },
};

#[derive(Clone, Copy)]
struct Target {
    function: FunctionRef,
    prefix: Prefix,
}

/// Expansion copies work. A surviving machine edge shares the callee
/// and spends neither expansion work nor dynamic dispatch alternatives.
pub(super) const EXPANSION_LIMIT: usize = 128;

/// Preserve both banks even if the caller exhausts its expansion budget.
/// A dispatch group shares the evaluation and the publication decision.
#[derive(Clone, Copy)]
struct Site {
    index: usize,
    call: CallSite,
}

impl Projection<'_> {
    pub(super) fn plan_call(
        &self,
        index: usize,
        call: CallSite,
        budget: &mut usize,
    ) -> JitInstruction {
        if call.self_tail || matches!(call.target, CallTarget::Native(_) | CallTarget::Helper(_)) {
            return JitInstruction::Call(call);
        }
        let site = Site { index, call };
        if self.calls == CallPolicy::Inline
            && let Some(site) = self.inline_call(site, budget)
        {
            JitInstruction::Inline(Box::new(site))
        } else {
            let candidate = match call.target {
                CallTarget::Closure(_) => match self.receiver_origin(index) {
                    Some(Operands::MakeClosure { target, .. }) => Some(target),
                    _ => None,
                },
                _ => None,
            };
            match direct_call(
                self.program,
                [self.function.refs.len(), self.slots.len()],
                call,
                candidate,
            ) {
                Some(direct) => JitInstruction::Direct(Box::new(direct)),
                None => JitInstruction::Call(call),
            }
        }
    }

    fn inline_call(&self, site: Site, budget: &mut usize) -> Option<InlineCall> {
        let Site { index, call } = site;
        // The image planner sees the complete scalar callee with its
        // original PCs. Preserve that edge even in a caller with roots.
        // The poll-aware leaf and managed receiver summaries still carry
        // facts the ordinary expansion cannot use.
        if !EXECUTION_CANCELLATION
            && call.args.roots == 0
            && matches!(call.target, CallTarget::Current(_))
        {
            return None;
        }
        // A group result has no scalar or setter summary. Keep its
        // ordinary machine edge eligible independently of substitution.
        if *budget == 0 || matches!(call.result, JitSlot::Group(..)) {
            return None;
        }
        let result = call.scalar_result();
        if !self.has_roots && result.is_none() {
            return None;
        }
        let site = self.select_call(index, call.target, |target| {
            let (body, depth) = self.body_at(target, result)?;
            // A direct scalar leaf has exactly one call poll and no visible
            // effects before its result. Flattened calls lose their inner PCs.
            if EXECUTION_CANCELLATION
                && (depth != 1
                    || target.prefix != Prefix::None
                    || !matches!(body, InlineBody::Scalar { .. }))
            {
                return None;
            }
            let args = if self.has_roots {
                self.bank_args(call.args, target)?
            } else {
                InlineArgs::Snapshot(call.args.scalars)
            };
            if !EXECUTION_CANCELLATION
                && matches!(call.target, CallTarget::Current(_))
                && result.is_some()
            {
                return None;
            }
            Some(InlineCall {
                pc: call.pc,
                target: call.target,
                args,
                depth: depth.try_into().ok()?,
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

    fn body_at(&self, target: Target, result: Option<u32>) -> Option<(InlineBody, u32)> {
        let function = target.function;
        match (self.program.inline_target(function)?, result) {
            (InlineTarget::Scalar { value, depth }, Some(result)) => {
                let body = match value {
                    ScalarExpr::Field { ordinal } => {
                        self.field_body(function, *ordinal, Some(result))?
                    }
                    value => InlineBody::Scalar {
                        result,
                        value: value.clone(),
                    },
                };
                Some((body, *depth))
            }
            (InlineTarget::Store, None) if target.prefix == Prefix::None => {
                Some((self.field_body(function, 0, None)?, 1))
            }
            _ => None,
        }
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
        let mut layouts = Layouts::new(self.program, module, callee);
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
            CallTarget::Interface {
                receiver,
                ancestor,
                method: ordinal,
            } => {
                let method = |supplier: Supplier| {
                    let table = supplier.table(ancestor)?;
                    let CompactTarget::Function(function) = *table.targets.get(ordinal as usize)?
                    else {
                        return None;
                    };
                    plan(Target {
                        function,
                        prefix: Prefix::Interface {
                            receiver,
                            scalar: SlotBank::for_value(&supplier.abi.receiver) == SlotBank::Scalar,
                        },
                    })
                };
                if let Some(Operands::MakeInterface { table, .. }) = self.receiver_origin(index) {
                    return method(self.program.supplier(self.id, table)?);
                }
                // Linking requires a supplier for every inherited application.
                // Compare full plans so the common operation includes the
                // receiver bank, field layout, argument shifts and admission.
                let ty = self.function.refs[receiver as usize].semantic_type();
                let group = self.targets.interfaces.get(ty)?;
                if group.len() > DISPATCH_LIMIT {
                    return None;
                }
                let mut sites = group.iter().copied().map(method);
                let mut shared = sites.next()??;
                for site in sites {
                    let mut other = site?;
                    // Stability is a guarantee of the whole supplier set.
                    // A single mutable field forces a fresh read for all.
                    if let (Some(left), Some(right)) = (
                        getter_mutability(&mut shared),
                        getter_mutability(&mut other),
                    ) {
                        *left |= *right;
                        *right = *left;
                    }
                    if shared != other {
                        return None;
                    }
                }
                Some(shared)
            }
            _ => None,
        }
    }

    fn bank_args(&self, inputs: CallArgs, target: Target) -> Option<InlineArgs> {
        let callee = self.program.function(target.function)?;
        let scalars = usize::from(inputs.scalars.count);
        let prefix = target.prefix;
        let captured = match prefix {
            Prefix::None => 0,
            Prefix::Closure { scalars, .. } => usize::from(scalars),
            Prefix::Interface { scalar, .. } => usize::from(scalar),
        };
        if scalars + captured > InlineCall::MAX_ARGS {
            return None;
        }
        let types = callee
            .scalars
            .get(..scalars + captured)?
            .iter()
            .map(|slot| scalar_type(slot.semantic_type()))
            .collect::<Option<Box<[_]>>>()?;
        let args = BankArgs {
            inputs,
            prefix,
            types,
        };
        Some(InlineArgs::Banks(Box::new(args)))
    }
}

/// Only a read can discard a stability proof. Stores must agree on
/// write permission before they can share any operation.
fn getter_mutability(site: &mut InlineCall) -> Option<&mut bool> {
    if let InlineBody::Field {
        transfer: Transfer::ReadScalar(_),
        layout:
            FieldLayout {
                shape: FieldShape::Struct { mutable },
                ..
            },
        ..
    } = &mut site.body
    {
        Some(mutable)
    } else {
        None
    }
}

pub(super) fn direct_call(
    program: &VerifiedCompactProgram,
    [ref_locals, scalar_locals]: [usize; 2],
    call: CallSite,
    candidate: Option<u32>,
) -> Option<DirectCall> {
    let (target, captures) = match call.target {
        CallTarget::Current(target) => (target, None),
        CallTarget::Closure(receiver) => {
            let target = candidate?;
            let entry = program.closure_entry(FunctionRef::new(target as usize))?;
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
    let id = FunctionRef::new(target as usize);
    let callee = program.function(id)?;
    if callee.is_async {
        return None;
    }
    // A semantic signature can also identify a closure with a different
    // physical ingress. Its captures precede the entire explicit window.
    let [refs, scalars] = program.flow(id).inputs;
    if refs != u32::from(call.args.roots) + captures.map_or(0, |c| u32::from(c.refs))
        || scalars
            != u32::from(call.args.scalars.count) + captures.map_or(0, |c| u32::from(c.scalars))
        || program
            .groups(id)
            .and_then(|g| g.result())
            .map(|layout| (layout.width(), layout.has_root()))
            != match call.result {
                JitSlot::Group(ids, root) => Some((ids.width(), root.is_some())),
                _ => None,
            }
    {
        return None;
    }
    let mut args = call.args;
    args.ref_base = placement(args.roots, args.ref_base, ref_locals)?;
    args.scalars.base = placement(args.scalars.count, args.scalars.base, scalar_locals)?;
    if captures.is_some() && args.roots != 0 && !args.deferred {
        return None;
    }
    Some(DirectCall {
        scalar_receiver: scalar_receiver(callee),
        slot: None,
        captures,
        args,
        pc: call.pc as usize,
        target: target as usize,
        result: call.result,
    })
}

/// An empty user window starts after all projected locals, even when
/// the callee has a hidden prefix. Preserve nonempty bases for replay.
fn placement(users: u16, wire: u16, locals: usize) -> Option<u16> {
    let locals = u16::try_from(locals).ok()?;
    let base = if users == 0 { locals } else { wire };
    (base >= locals).then_some(base)
}
