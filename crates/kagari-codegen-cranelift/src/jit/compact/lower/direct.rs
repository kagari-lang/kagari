//! Private calls use machine arguments. Only a child that can expose
//! its frame borrows the caller's outgoing Scratch area.
use super::{BodyLowering, call::capacity, check_cancel, region::Failure};
use crate::{
    internal_error,
    jit::compact::{
        abi,
        banks::clear_words,
        plan::{Admission, Call, Plan},
    },
};
use cranelift_codegen::ir::{self, AbiParam, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_module::{FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    heap,
    jit::{
        COUNT_PRIVATE_ENTRIES, CallArgs, CallSite, CallTarget, DirectCall, JitBanks, JitCapacity,
        JitLeafBinding, JitSlot, JitTrapOrigin, JitVmCtx, origins::Transition,
    },
};
use std::{collections::BTreeMap, mem::offset_of};

pub(super) struct DirectCalls<'a> {
    plan: &'a Plan,
    imports: BTreeMap<FuncId, ir::FuncRef>,
    finish: Option<ir::SigRef>,
}

impl<'a> DirectCalls<'a> {
    pub(super) fn new(
        plan: &'a Plan,
        module: &mut impl Module,
        function: &mut ir::Function,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut imports = BTreeMap::new();
        for (_, route) in &plan.calls {
            check_cancel(cancel)?;
            if let Call::Machine(target, ..) = route {
                imports
                    .entry(target.id)
                    .or_insert_with(|| module.declare_func_in_func(target.id, function));
            }
        }
        Ok(Self {
            plan,
            imports,
            finish: None,
        })
    }
}

/// Only a pending child must restore the parent root base on success.
struct Child {
    parent_roots: Option<ir::Value>,
    inputs: Vec<ir::Value>,
}

struct LeafCall<'a> {
    pc: usize,
    result: JitSlot,
    args: CallArgs,
    sources: &'a [u32],
}

enum LeafTarget {
    Local(usize),
    Bound(ir::Value),
}

impl BodyLowering<'_> {
    fn fallback_call(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let imports = &self.direct_calls.plan.imports;
        if let Some(slot) = site.slot
            && let Ok(index) = imports.binary_search_by_key(&slot.index(), |s| s.index())
        {
            let miss = self.miss_block();
            self.imported_call(site, index, miss)?;
            return self.recover(miss, |this| this.replay_direct(site, cancel));
        }
        self.replay_direct(site, cancel)
    }

    fn replay_direct(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let result = match site.result {
            JitSlot::Scalar(slot) => Some(slot),
            _ => None,
        };
        let sources = site.deferred_roots(&self.flow.body.ssa.operands);
        self.replay(site.pc, site.args, sources, result, false, cancel)
    }

    /// Runtime has admitted each non-null binding for the full invocation.
    /// Even if the defining target is absent from this compilation, the
    /// evaluated operands carry the checked signature of the stable slot.
    fn imported_call(
        &mut self,
        site: &DirectCall,
        index: usize,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        let flags = MemFlagsData::trusted().with_readonly();
        let table = self.builder.ins().load(
            self.pointer,
            flags,
            self.vmctx,
            offset_of!(JitVmCtx, bindings) as i32,
        );
        self.require(table, miss);
        let offset = (index * size_of::<JitLeafBinding>()) as i64;
        let binding = self.builder.ins().iadd_imm_u(table, offset);
        let mut args = site.args;
        let receiver = if site.scalar_receiver {
            let operand = self
                .arguments(args.scalars)?
                .next()
                .ok_or_else(|| internal_error("missing imported scalar receiver"))?;
            args.scalars.first += 1;
            args.scalars.count -= 1;
            Some(self.argument_bits(operand)?)
        } else {
            None
        };
        self.bound_leaf(
            LeafCall {
                pc: site.pc,
                result: site.result,
                args,
                sources: site.deferred_roots(&self.flow.body.ssa.operands),
            },
            binding,
            receiver,
            miss,
        )
    }

    // Both a residual interface operation and the miss of a substituted
    // method retain the original view, receiver and argument snapshot.
    pub(super) fn ordinary_call(
        &mut self,
        site: CallSite,
        sources: &[u32],
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let pc = site.pc as usize;
        let replay = |this: &mut Self| {
            this.replay(
                pc,
                site.args,
                sources,
                site.scalar_result(),
                site.self_tail,
                cancel,
            )
        };
        if !self.direct_heap || EXECUTION_CANCELLATION {
            return replay(self);
        }
        let CallTarget::Interface {
            receiver,
            method: Some(ordinal),
            ..
        } = site.target
        else {
            return replay(self);
        };
        let miss = self.miss_block();
        let boxed = self.load_root(receiver)?;
        let binding = self.method_binding(boxed, ordinal, miss)?;
        let receiver = self.prefix_word(boxed, 0);
        self.bound_leaf(
            LeafCall {
                pc,
                result: site.result,
                args: site.args,
                sources,
            },
            binding,
            Some(receiver),
            miss,
        )?;
        self.recover(miss, replay)
    }

    // A box names a lineage-stable application. The adopted table covers
    // all applications and the verifier proved the exact view and ordinal.
    fn method_binding(
        &mut self,
        boxed: ir::Value,
        ordinal: u32,
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        let flags = MemFlagsData::trusted().with_readonly();
        let rows = self.builder.ins().load(
            self.pointer,
            flags,
            self.vmctx,
            offset_of!(JitVmCtx, method_rows) as i32,
        );
        self.require(rows, miss);
        let credit = self.calls.credit()?;
        let machine = self
            .builder
            .ins()
            .band_imm_s(credit, JitCapacity::MACHINE as i64);
        self.require(machine, miss);
        let application =
            self.builder
                .ins()
                .load(types::I32, MemFlagsData::trusted(), boxed, heap::AUX as i32);
        let application = self.builder.ins().uextend(self.pointer, application);
        let offset = self
            .builder
            .ins()
            .imul_imm_u(application, size_of::<usize>() as i64);
        let row = self.builder.ins().iadd(rows, offset);
        let base = self.builder.ins().load(self.pointer, flags, row, 0);
        let index = self.builder.ins().iadd_imm_u(base, i64::from(ordinal));
        let offset = self
            .builder
            .ins()
            .imul_imm_u(index, size_of::<JitLeafBinding>() as i64);
        let methods = self.builder.ins().load(
            self.pointer,
            flags,
            self.vmctx,
            offset_of!(JitVmCtx, methods) as i32,
        );
        Ok(self.builder.ins().iadd(methods, offset))
    }

    fn bound_leaf(
        &mut self,
        site: LeafCall<'_>,
        binding: ir::Value,
        receiver: Option<ir::Value>,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        let function = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted().with_readonly(),
            binding,
            offset_of!(JitLeafBinding, function) as i32,
        );
        self.require(function, miss);
        let mut signature = abi::core_signature(
            self.module,
            false,
            usize::from(site.args.roots) + usize::from(receiver.is_some()),
        );
        let mut inputs = vec![self.vmctx];
        inputs.extend(receiver);
        self.root_arguments(site.args, site.sources, &mut inputs)?;
        for operand in self.arguments(site.args.scalars)? {
            check_cancel(self.cancel)?;
            let (ty, value) = self.argument(operand)?;
            signature.params.push(AbiParam::new(abi::scalar_type(ty)?));
            inputs.push(value);
        }
        let signature = self.builder.import_signature(signature);
        let call = self
            .builder
            .ins()
            .call_indirect(signature, function, &inputs);
        self.mark_call(call, Transition::Private(site.pc as u32));
        let [bits, terminal] = *self
            .builder
            .inst_results(call)
            .first_chunk()
            .expect("private results");
        if COUNT_PRIVATE_ENTRIES {
            self.count_child();
        }
        self.complete_terminal(
            site.pc,
            site.result,
            bits,
            terminal,
            LeafTarget::Bound(binding),
        )
    }

    pub(super) fn dispatch(
        &mut self,
        group: &[DirectCall],
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let first = group
            .first()
            .ok_or_else(|| internal_error("empty closure dispatch"))?;
        let inputs = first
            .captures
            .ok_or_else(|| internal_error("missing closure receiver"))?;
        if !group
            .iter()
            .any(|site| self.direct_calls.plan.route(site).is_some())
        {
            self.prepare_outgoing()?;
            return self.fallback_call(first, cancel);
        }
        let miss = self.builder.create_block();
        let done = self.builder.create_block();
        self.builder.set_cold_block(miss);
        // A verified callable is a live object. Its weak entry pins
        // the lease. Expanded arms already have a current binding.
        // Machine arms check active capacity before transferring.
        let receiver = self.load_root(inputs.receiver)?;
        let actual = self.builder.ins().load(
            types::I16,
            MemFlagsData::trusted(),
            receiver,
            heap::TAG as i32,
        );
        let mut returned = None;
        for site in group {
            let Some(route) = self.direct_calls.plan.route(site) else {
                continue;
            };
            let matched = self.builder.create_block();
            let next = self.builder.create_block();
            let expected = site.captures.expect("planned dispatch arm").dispatch_tag;
            let hit = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::Equal, actual, i64::from(expected));
            self.builder.ins().brif(hit, matched, &[], next, &[]);
            self.builder.switch_to_block(matched);
            if let Some(words) = self.route(site, route, miss, cancel)? {
                // A verified group has one original caller, argument window
                // and result. Only ingress and the callee depend on the arm.
                let exit = *returned.get_or_insert_with(|| {
                    let exit = self.builder.create_block();
                    for ty in [types::I64, types::I64, self.pointer] {
                        self.builder.append_block_param(exit, ty);
                    }
                    exit
                });
                self.builder.ins().jump(exit, &words.map(Into::into));
            } else {
                self.builder.ins().jump(done, &[]);
            }
            self.builder.switch_to_block(next);
        }
        self.builder.ins().jump(miss, &[]);
        if let Some(exit) = returned {
            self.builder.switch_to_block(exit);
            let words = *self
                .builder
                .block_params(exit)
                .first_chunk()
                .expect("child return");
            self.complete_child(first, words)?;
            self.builder.ins().jump(done, &[]);
        }
        self.builder.switch_to_block(miss);
        self.prepare_outgoing()?;
        self.fallback_call(first, cancel)?;
        self.builder.ins().jump(done, &[]);
        self.builder.switch_to_block(done);
        Ok(())
    }

    pub(super) fn direct(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        if let Some(parent) = &self.region {
            return self.expand(site, parent.failure, parent.path, false, cancel);
        }
        let Some(route) = self.direct_calls.plan.route(site) else {
            self.prepare_outgoing()?;
            return self.fallback_call(site, cancel);
        };
        if matches!(route, Call::Terminal) {
            return self.expand_terminal(site, cancel);
        }
        let miss = self.miss_block();
        let call = |this: &mut Self| {
            if let Some(words) = this.route(site, route, miss, cancel)? {
                this.complete_child(site, words)?;
            }
            Ok(())
        };
        if let Call::Machine(_, _, Some(partial)) = route {
            let slow = self.miss_block();
            self.expand(site, Failure::Replay(slow), Some(partial), false, cancel)?;
            self.recover(slow, call)?;
        } else {
            call(self)?;
        }
        if matches!(route, Call::Machine(_, Admission::Reserved, _)) {
            return Ok(());
        }
        self.recover(miss, |this| this.fallback_call(site, cancel))
    }

    /// No failure after a machine call can replay the original call.
    /// Only calls with a pending frame need the shared return path.
    /// Expansions and unexposed children commit in their own arm.
    fn route(
        &mut self,
        site: &DirectCall,
        route: &Call,
        miss: ir::Block,
        cancel: &CancellationToken,
    ) -> Result<Option<[ir::Value; 3]>, BackendCompileError> {
        let (target, demand) = match *route {
            Call::Terminal => return Err(internal_error("terminal expansion in dispatch")),
            Call::Expand { defer_entry } => {
                self.expand(site, Failure::Replay(miss), None, defer_entry, cancel)?;
                return Ok(None);
            }
            Call::Machine(target, demand, _) => (target, demand),
        };
        let function = self.direct_calls.imports[&target.id];
        let flags = MemFlagsData::trusted();
        if let Admission::Check(need) = demand {
            let available = self.calls.credit()?;
            let ready = capacity(&mut self.builder, available, need);
            self.require(ready, miss);
        } else if target.framed() || target.literals.is_some() {
            return Err(internal_error("reserved target can require publication"));
        }
        // A literal-free intermediate can cross modules without switching
        // tables. Compare with the actual outer table even for local calls.
        if let Some(owner) = target.literals {
            let table = self.builder.ins().load(
                types::I32,
                flags,
                self.vmctx,
                offset_of!(JitVmCtx, constant_owner) as i32,
            );
            let same = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::Equal, table, i64::from(owner));
            self.require(same, miss);
        }
        let credit = if target.framed() {
            let available = self.calls.credit()?;
            let cost = JitCapacity::demand(1, 1, site.consumed)
                .ok_or_else(|| internal_error("invalid child displacement"))?;
            Some(self.builder.ins().iadd_imm_s(available, -(cost as i64)))
        } else {
            None
        };
        let frame = self.child_inputs(site, credit, cancel)?;
        let call = self.builder.ins().call(function, &frame.inputs);
        self.mark_call(call, Transition::Private(site.pc as u32));
        let [bits, terminal] = *self
            .builder
            .inst_results(call)
            .first_chunk()
            .expect("private results");
        if COUNT_PRIVATE_ENTRIES {
            self.count_child();
        }
        if let Some(roots) = frame.parent_roots {
            return Ok(Some([bits, terminal, roots]));
        }

        self.complete_terminal(
            site.pc,
            site.result,
            bits,
            terminal,
            LeafTarget::Local(site.target),
        )?;
        Ok(None)
    }

    fn complete_terminal(
        &mut self,
        pc: usize,
        result: JitSlot,
        bits: ir::Value,
        terminal: ir::Value,
        target: LeafTarget,
    ) -> Result<(), BackendCompileError> {
        // A leaf can fail only with a scalar trap. Preserve the actual
        // parent for publication and send the child's origin on this exit.
        let failed = abi::leaf_failed(&mut self.builder, terminal);
        let fault = self.miss_block();
        let done = self.builder.create_block();
        self.builder.ins().brif(failed, fault, &[], done, &[]);
        self.builder.switch_to_block(fault);
        self.publish_roots(pc)?;
        self.prepare_outgoing()?;
        let origin = JitTrapOrigin::encode(
            match target {
                LeafTarget::Local(index) => index,
                LeafTarget::Bound(_) => 0,
            },
            pc,
        )
        .ok_or_else(|| internal_error("invalid private trap origin"))?;
        let caller = self
            .builder
            .ins()
            .iconst(types::I64, (origin & JitTrapOrigin::CALLER_MASK) as i64);
        let origin = if let LeafTarget::Bound(binding) = target {
            let body = self.builder.ins().load(
                types::I32,
                MemFlagsData::trusted().with_readonly(),
                binding,
                offset_of!(JitLeafBinding, body) as i32,
            );
            let body = self.builder.ins().uextend(types::I64, body);
            let body = self.builder.ins().ishl_imm_u(body, 32);
            self.builder.ins().bor(body, caller)
        } else {
            self.builder.ins().iconst(types::I64, origin as i64)
        };
        // A nested terminal expansion names its own failing body. The
        // nearest physical caller is still at this machine call.
        let nested = self
            .builder
            .ins()
            .band_imm_s(bits, !JitTrapOrigin::CALLER_MASK as i64);
        let rebased = self.builder.ins().bor(nested, caller);
        let origin = self.builder.ins().select(bits, rebased, origin);
        if self.out.is_some() && matches!(target, LeafTarget::Bound(_)) {
            // Only a standalone public entry is certainly the outer frame.
            let status = abi::high_word(&mut self.builder, terminal);
            self.return_failure(status, origin);
        } else {
            self.finish_child(pc, terminal, origin)?;
            self.builder.ins().jump(done, &[]);
        }
        self.builder.switch_to_block(done);
        match result {
            JitSlot::Empty => {}
            JitSlot::Scalar(dst) => self.write_bits(dst, bits)?,
            JitSlot::Root(dst) => self.store_root(dst, bits)?,
        }
        self.retire_staged()
    }

    /// The third word remains opaque until the pending and status checks
    /// prove that Runtime did not move or publish this caller's roots.
    fn complete_child(
        &mut self,
        site: &DirectCall,
        [bits, terminal, roots]: [ir::Value; 3],
    ) -> Result<(), BackendCompileError> {
        let pending = self.header_word(self.runtime, offset_of!(JitBanks, pending));
        // A stateful transfer consumed the chain. Only an unpublished
        // success can pop a PC and resume with the saved root base.
        let status = abi::high_word(&mut self.builder, terminal);
        let failed = self.builder.ins().icmp_imm_u(IntCC::NotEqual, status, 0);
        let published = self.builder.ins().icmp_imm_u(IntCC::Equal, pending, 0);
        let finish = self.builder.ins().bor(failed, published);
        let ordinary = self.builder.create_block();
        let publish = self.builder.create_block();
        self.builder.set_cold_block(publish);
        self.builder.ins().brif(finish, publish, &[], ordinary, &[]);

        self.builder.switch_to_block(publish);
        // Published references are read from their original rooted source.
        // On failure all result types can carry an expanded trap origin.
        let scalar = if matches!(site.result, JitSlot::Scalar(_)) {
            bits
        } else {
            let zero = self.builder.ins().iconst(types::I64, 0);
            self.builder.ins().select(failed, bits, zero)
        };
        self.finish_child(site.pc, terminal, scalar)?;
        let completed = self.builder.create_block();
        self.builder.ins().jump(completed, &[]);

        self.builder.switch_to_block(ordinary);
        // Only this edge guarantees the caller root base is still live.
        let previous = self.builder.ins().iadd_imm_s(pending, -1);
        self.set_banks(site, previous, roots);
        if let JitSlot::Root(dst) = site.result {
            self.store_root(dst, bits)?;
        }
        // A core can defer the entire suffix until a stateful transfer
        // or its C adapter. A standalone entry has no adapter.
        if !self.private_outgoing {
            self.clear_outgoing()?;
        }
        self.builder.ins().jump(completed, &[]);
        self.builder.switch_to_block(completed);
        if let JitSlot::Scalar(dst) = site.result {
            self.write_bits(dst, bits)?;
        }
        Ok(())
    }

    fn count_child(&mut self) {
        let flags = MemFlagsData::trusted();
        let offset = offset_of!(JitVmCtx, direct_entries) as i32;
        let count = self
            .builder
            .ins()
            .load(types::I64, flags, self.vmctx, offset);
        let count = self.builder.ins().iadd_imm_u(count, 1);
        self.builder.ins().store(flags, count, self.vmctx, offset);
    }

    fn child_inputs(
        &mut self,
        site: &DirectCall,
        credit: Option<ir::Value>,
        cancel: &CancellationToken,
    ) -> Result<Child, BackendCompileError> {
        let (captured_refs, captured_scalars) = match site.captures {
            Some(inputs) => self.captures(inputs)?,
            None => (Vec::new(), Vec::new()),
        };
        let body = self
            .bodies
            .get(site.target)
            .and_then(Option::as_ref)
            .ok_or_else(|| internal_error("unknown direct target"))?;
        if captured_refs.len() + usize::from(site.args.roots) != body.ref_count {
            return Err(internal_error("inconsistent direct root arity"));
        }
        let mut inputs = abi::inputs(body, self.vmctx, credit);
        let parent_roots = if credit.is_some() {
            self.publish_roots(site.pc)?;
            let roots = self.roots();
            let top = self
                .builder
                .ins()
                .iadd_imm_s(roots, i64::from(site.args.ref_base) * 8);
            let root_count = if EXECUTION_CANCELLATION {
                usize::from(site.extents[0])
            } else {
                body.refs.len()
            };
            self.populate_roots(site, top, root_count, &captured_refs, cancel)?;
            self.push_child(site, top);
            Some(roots)
        } else {
            inputs.extend(captured_refs);
            self.root_arguments(
                site.args,
                site.deferred_roots(&self.flow.body.ssa.operands),
                &mut inputs,
            )?;
            None
        };
        self.bind_scalars(site, body, &captured_scalars, |_, _, value| {
            inputs.push(value);
            Ok(())
        })?;
        if credit.is_none() && body.scalar_receiver {
            let first = 1 + body.ref_count;
            inputs[first] = self.pack_scalar(body.slots[0], inputs[first]);
            inputs[1..=first].rotate_right(1);
        }
        Ok(Child {
            parent_roots,
            inputs,
        })
    }

    // Deferred operands name their original definitions. Other arguments
    // may have been staged before a later expression mutated their source.
    fn root_arguments(
        &mut self,
        args: CallArgs,
        sources: &[u32],
        inputs: &mut Vec<ir::Value>,
    ) -> Result<(), BackendCompileError> {
        for index in 0..args.roots {
            check_cancel(self.cancel)?;
            inputs.push(self.root_input(sources, args.ref_base.into(), index)?);
        }
        Ok(())
    }

    fn push_child(&mut self, site: &DirectCall, top: ir::Value) {
        let flags = MemFlagsData::trusted();
        let previous = self.header_word(self.runtime, offset_of!(JitBanks, pending));
        let sites = self.header_word(self.runtime, offset_of!(JitBanks, sites));
        // Publication capacity guarantees a free PC word. A verified word
        // start fits u32, independently of the host pointer width.
        let offset = self.builder.ins().ishl_imm_u(previous, 2);
        let address = self.builder.ins().iadd(sites, offset);
        let pc = self.builder.ins().iconst(types::I32, site.pc as i64);
        self.builder.ins().store(flags, pc, address, 0);
        let pending = self.builder.ins().iadd_imm_u(previous, 1);
        self.set_banks(site, pending, top);
    }

    fn populate_roots(
        &mut self,
        site: &DirectCall,
        top: ir::Value,
        roots: usize,
        captures: &[ir::Value],
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let users = usize::from(site.args.roots);
        let args = users + captures.len();
        if args > roots || roots > usize::from(site.extents[0]) {
            return Err(internal_error("invalid direct root window"));
        }
        // Roots already in place need no moves. A capture prefix shifts
        // every user argument and requires its original local source.
        let sources = site.deferred_roots(&self.flow.body.ssa.operands);
        if !captures.is_empty() && sources.len() != users {
            return Err(internal_error("incomplete direct root sources"));
        }
        for (i, &word) in captures.iter().enumerate() {
            check_cancel(cancel)?;
            self.store_word(top, i as u32, word)?;
        }
        for (i, &src) in sources.iter().enumerate() {
            check_cancel(cancel)?;
            let word = self.load_root(src)?;
            self.store_word(top, (captures.len() + i) as u32, word)?;
        }
        clear_words(&mut self.builder, top, args as u32..roots as u32)
    }

    fn set_banks(&mut self, site: &DirectCall, pending: ir::Value, roots: ir::Value) {
        let flags = MemFlagsData::trusted();
        self.builder.ins().store(
            flags,
            pending,
            self.runtime,
            offset_of!(JitBanks, pending) as i32,
        );
        if site.args.ref_base != 0 {
            self.builder.ins().store(
                flags,
                roots,
                self.runtime,
                offset_of!(JitBanks, roots) as i32,
            );
        }
    }

    fn finish_child(
        &mut self,
        pc: usize,
        terminal: ir::Value,
        payload: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let signature = *self.direct_calls.finish.get_or_insert_with(|| {
            abi::import_callback(
                self.module,
                &mut self.builder,
                [self.pointer, types::I64, types::I64],
                types::I32,
            )
        });
        let function = self.header_word(self.vmctx, offset_of!(JitVmCtx, finish));
        let status = self.transfer(
            Transition::Finish(pc as u32),
            signature,
            function,
            &[self.runtime, terminal, payload],
        );
        self.resume(pc, status)
    }
}
