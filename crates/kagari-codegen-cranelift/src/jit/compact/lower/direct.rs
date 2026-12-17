//! Private calls use machine arguments. Only a child that can expose
//! its frame borrows the caller's outgoing Scratch area.
mod placement;

use super::{BodyLowering, call::capacity, check_cancel, region::Failure};
use crate::{
    internal_error,
    jit::compact::{
        abi::{self, Supply},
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
        COUNT_PRIVATE_ENTRIES, CallArgs, CallSite, CallTarget, ClosureDispatch, DirectCall,
        JIT_LEAF_PAGE_SIZE, JitBanks, JitCapacity, JitLeafBinding, JitSlot, JitTrapOrigin,
        JitVmCtx, origins::Transition,
    },
};
use std::{collections::BTreeMap, mem::offset_of};

pub(super) struct DirectCalls {
    imports: BTreeMap<FuncId, ir::FuncRef>,
    finish: Option<ir::SigRef>,
}

impl DirectCalls {
    pub(super) fn new(
        plan: &Plan,
        plans: &[Plan],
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
        for placement in plan.placements.values() {
            check_cancel(cancel)?;
            let id = plans[placement.predicate]
                .core
                .expect("declared predicate")
                .id;
            imports
                .entry(id)
                .or_insert_with(|| module.declare_func_in_func(id, function));
        }
        Ok(Self {
            imports,
            finish: None,
        })
    }
}

struct LeafCall {
    pc: usize,
    result: JitSlot,
    args: CallArgs,
}

enum LeafTarget {
    Local(usize),
    Bound(ir::Value),
}

enum LeafPrefix {
    Ordinary(Option<ir::Value>),
    Closure(ir::Value),
}

impl BodyLowering<'_> {
    fn fallback_call(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let replay = |this: &mut Self| this.replay(site.pc, site.args, site.result, false, cancel);
        let slot = match site.slot {
            Some(slot) if self.plan.direct_heap && !EXECUTION_CANCELLATION => slot,
            _ => return replay(self),
        };
        // The evaluated operands carry the stable slot's signature even
        // when this compilation does not contain the selected body.
        let miss = self.miss_block();
        let table = self.binding_table(offset_of!(JitVmCtx, bindings), miss)?;
        // Fold both offsets here, including when CLIF optimization is off.
        let page_offset = (slot.index() / JIT_LEAF_PAGE_SIZE) * size_of::<usize>();
        let address = self.builder.ins().iadd_imm_u(table, page_offset as i64);
        let page = self.binding_page(address);
        let offset = (slot.index() % JIT_LEAF_PAGE_SIZE) * size_of::<JitLeafBinding>();
        let binding = self.builder.ins().iadd_imm_u(page, offset as i64);
        let mut args = site.args;
        let receiver = if site.scalar_receiver {
            let operand = self
                .arguments(args.scalars)?
                .next()
                .ok_or_else(|| internal_error("missing scalar receiver"))?;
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
            },
            binding,
            LeafPrefix::Ordinary(receiver),
            miss,
        )?;
        self.recover(miss, replay)
    }

    // Both a residual interface operation and the miss of a substituted
    // method retain the original view, receiver and argument snapshot.
    pub(super) fn ordinary_call(
        &mut self,
        site: CallSite,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let pc = site.pc as usize;
        let replay =
            |this: &mut Self| this.replay(pc, site.args, site.result, site.self_tail, cancel);
        let (receiver, ancestor, method) = match site.target {
            CallTarget::Interface {
                receiver,
                ancestor,
                method,
            } if self.plan.direct_heap && !EXECUTION_CANCELLATION => (receiver, ancestor, method),
            _ => {
                self.prepare_outgoing()?;
                return replay(self);
            }
        };
        let miss = self.miss_block();
        let boxed = self.load_root(receiver)?;
        let binding = self.method_binding(boxed, ancestor, method, miss)?;
        let receiver = self.prefix_word(boxed, 0);
        self.bound_leaf(
            LeafCall {
                pc,
                result: site.result,
                args: site.args,
            },
            binding,
            LeafPrefix::Ordinary(Some(receiver)),
            miss,
        )?;
        self.recover(miss, replay)
    }

    // The slot and lease directories are independent. Runtime pins each
    // selected leaf. A nested caller spends its remaining credit.
    fn binding_table(
        &mut self,
        offset: usize,
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        let table = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted().with_readonly(),
            self.vmctx,
            offset as i32,
        );
        self.require(table, miss);
        let credit = self.calls.credit()?;
        let machine = self
            .builder
            .ins()
            .band_imm_s(credit, JitCapacity::MACHINE as i64);
        self.require(machine, miss);
        Ok(table)
    }

    // The pinned directory maps even a completely missing page to
    // initialized slots. bound_leaf checks the selected function.
    fn binding_page(&mut self, address: ir::Value) -> ir::Value {
        self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted().with_readonly(),
            address,
            0,
        )
    }

    // A box names a lineage-stable application. The adopted table covers
    // all applications and the verifier proved the exact view and ordinal.
    fn method_binding(
        &mut self,
        boxed: ir::Value,
        ancestor: u16,
        ordinal: u32,
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        let table = self.binding_table(offset_of!(JitVmCtx, bindings), miss)?;
        let flags = MemFlagsData::trusted().with_readonly();
        let rows = self.builder.ins().load(
            self.pointer,
            flags,
            self.vmctx,
            offset_of!(JitVmCtx, method_rows) as i32,
        );
        let application =
            self.builder
                .ins()
                .load(types::I32, MemFlagsData::trusted(), boxed, heap::AUX as i32);
        let application = self.builder.ins().uextend(self.pointer, application);
        let mut word = |index, displacement: i64| {
            let index = self.builder.ins().iadd_imm_u(index, displacement);
            let offset = self
                .builder
                .ins()
                .imul_imm_u(index, size_of::<usize>() as i64);
            let address = self.builder.ins().iadd(rows, offset);
            self.builder.ins().load(self.pointer, flags, address, 0)
        };
        let mut base = word(application, 0);
        if ancestor != 0 {
            base = word(base, -i64::from(ancestor));
        }
        let slot = word(base, i64::from(ordinal));
        Ok(self.indexed_binding(table, slot))
    }

    fn closure_binding(
        &mut self,
        tag: ir::Value,
        signature: u32,
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        if signature == 0 {
            return Err(internal_error("invalid closure signature"));
        }
        let table = self.binding_table(offset_of!(JitVmCtx, closures), miss)?;
        let slot = self.builder.ins().uextend(self.pointer, tag);
        let count = self.header_word(self.vmctx, offset_of!(JitVmCtx, closure_count));
        let valid = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThan, slot, count);
        self.require(valid, miss);
        let binding = self.indexed_binding(table, slot);
        let actual = self.builder.ins().load(
            types::I32,
            MemFlagsData::trusted().with_readonly(),
            binding,
            offset_of!(JitLeafBinding, signature) as i32,
        );
        let same = self
            .builder
            .ins()
            .icmp_imm_u(IntCC::Equal, actual, i64::from(signature));
        self.require(same, miss);
        Ok(binding)
    }

    fn indexed_binding(&mut self, table: ir::Value, slot: ir::Value) -> ir::Value {
        let index = self
            .builder
            .ins()
            .ushr_imm_u(slot, i64::from(JIT_LEAF_PAGE_SIZE.trailing_zeros()));
        let page_offset = self
            .builder
            .ins()
            .imul_imm_u(index, size_of::<usize>() as i64);
        let address = self.builder.ins().iadd(table, page_offset);
        let page = self.binding_page(address);
        let within = self
            .builder
            .ins()
            .band_imm_u(slot, (JIT_LEAF_PAGE_SIZE - 1) as i64);
        let offset = self
            .builder
            .ins()
            .imul_imm_u(within, size_of::<JitLeafBinding>() as i64);
        self.builder.ins().iadd(page, offset)
    }

    fn bound_leaf(
        &mut self,
        site: LeafCall,
        binding: ir::Value,
        prefix: LeafPrefix,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        let function = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted().with_readonly(),
            binding,
            offset_of!(JitLeafBinding, function) as i32,
        );
        self.require(function, miss);
        let mut inputs = vec![self.vmctx];
        let closure = matches!(prefix, LeafPrefix::Closure(_));
        let mut refs = usize::from(site.args.roots);
        match prefix {
            LeafPrefix::Ordinary(receiver) => {
                refs += usize::from(receiver.is_some());
                inputs.extend(receiver);
            }
            LeafPrefix::Closure(owner) => {
                // Only a checked, non-collecting leaf can borrow these
                // addresses. The live object's prefix counts govern layout.
                let count = self.builder.ins().uload16(
                    self.pointer,
                    MemFlagsData::trusted(),
                    owner,
                    heap::AUX as i32,
                );
                let offset = self.builder.ins().ishl_imm_u(count, 3);
                let roots = self.builder.ins().iadd_imm_u(owner, heap::HEADER as i64);
                let scalars = self.builder.ins().iadd(roots, offset);
                inputs.extend([roots, scalars]);
            }
        }
        let mut signature = abi::core_signature(self.module, false, closure, refs);
        self.root_arguments(site.args, &mut inputs)?;
        for operand in self.arguments(site.args.scalars)? {
            check_cancel(self.cancel)?;
            let (ty, value) = self.argument(operand)?;
            signature.params.push(AbiParam::new(abi::scalar_type(ty)?));
            inputs.push(value);
        }
        if matches!(site.result, JitSlot::Group(..)) {
            signature.params.push(AbiParam::new(self.pointer));
            inputs.push(self.result_address(site.result));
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
        group: &ClosureDispatch,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let call = group.call;
        let CallTarget::Closure(source) = call.target else {
            return Err(internal_error("missing closure receiver"));
        };
        let indirect = group
            .signature
            .filter(|_| self.plan.direct_heap && !EXECUTION_CANCELLATION);
        if indirect.is_none()
            && !group
                .arms
                .iter()
                .any(|site| self.plan.route(site).is_some())
        {
            return self.ordinary_call(call, cancel);
        }
        let miss = self.builder.create_block();
        let done = self.builder.create_block();
        self.builder.set_cold_block(miss);
        // A verified callable is a live object. Its weak entry pins
        // the lease. Expanded arms already have a current binding.
        // Machine arms check active capacity before transferring.
        let receiver = self.load_root(source)?;
        // Compare every candidate against the same zero-extended tag.
        // Narrow CLIF operands can require a fresh mask at each compare.
        let actual = self.builder.ins().uload16(
            types::I32,
            MemFlagsData::trusted(),
            receiver,
            heap::TAG as i32,
        );
        let mut returned = None;
        for site in &group.arms {
            let Some(route) = self.plan.route(site) else {
                continue;
            };
            let Some(captures) = site.captures else {
                return Err(internal_error("missing dispatch captures"));
            };
            if site.result != call.result
                || site.pc != call.pc as usize
                || captures.receiver != source
            {
                return Err(internal_error("mismatched dispatch arm"));
            }
            let matched = self.builder.create_block();
            let next = self.builder.create_block();
            let expected = captures.dispatch_tag;
            let hit = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::Equal, actual, i64::from(expected));
            self.builder.ins().brif(hit, matched, &[], next, &[]);
            self.builder.switch_to_block(matched);
            if let Some(words) = self.route(site, route, miss, None, cancel)? {
                // A verified group has one original caller, argument window
                // and result. Only ingress and the callee depend on the arm.
                let exit = *returned.get_or_insert_with(|| {
                    let exit = self.builder.create_block();
                    for ty in [types::I64; 2] {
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
        if let Some(signature) = indirect {
            let binding = self.closure_binding(actual, signature, miss)?;
            self.bound_leaf(
                LeafCall {
                    pc: call.pc as usize,
                    result: call.result,
                    args: call.args,
                },
                binding,
                LeafPrefix::Closure(receiver),
                miss,
            )?;
            self.builder.ins().jump(done, &[]);
        } else {
            self.builder.ins().jump(miss, &[]);
        }
        if let Some(exit) = returned {
            self.builder.switch_to_block(exit);
            let words = *self
                .builder
                .block_params(exit)
                .first_chunk()
                .expect("child return");
            self.complete_child(call.pc as usize, call.result, words)?;
            self.builder.ins().jump(done, &[]);
        }
        self.builder.switch_to_block(miss);
        self.ordinary_call(call, cancel)?;
        self.builder.ins().jump(done, &[]);
        self.builder.switch_to_block(done);
        Ok(())
    }

    pub(super) fn direct(
        &mut self,
        site: &DirectCall,
        passed: Option<ir::Value>,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        debug_assert!(self.region.is_none());
        let Some(route) = self.plan.route(site) else {
            self.prepare_outgoing()?;
            return self.fallback_call(site, cancel);
        };
        if let Call::Terminal(selections) = route {
            return self.expand_terminal(site, selections, cancel);
        }
        let miss = self.miss_block();
        let call = |this: &mut Self| {
            if let Some(words) = this.route(site, route, miss, passed, cancel)? {
                this.complete_child(site.pc, site.result, words)?;
            }
            Ok(())
        };
        if let Call::Machine(_, _, Some(partial)) = route {
            let slow = self.miss_block();
            self.expand(
                site,
                Failure::Replay(slow),
                Some(partial),
                false,
                &[],
                cancel,
            )?;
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
        passed: Option<ir::Value>,
        cancel: &CancellationToken,
    ) -> Result<Option<[ir::Value; 2]>, BackendCompileError> {
        let (target, demand) = match *route {
            Call::Terminal(_) => return Err(internal_error("terminal expansion in dispatch")),
            Call::Expand { defer_entry } => {
                self.expand(site, Failure::Replay(miss), None, defer_entry, &[], cancel)?;
                return Ok(None);
            }
            Call::Machine(target, demand, _) => (target, demand),
        };
        let function = self.direct_calls.imports[&target.id];
        let flags = MemFlagsData::trusted();
        let credit = if let Admission::Check { need, cost } = demand {
            let available = self.calls.credit()?;
            let ready = capacity(&mut self.builder, available, need);
            self.require(ready, miss);
            cost.map(|cost| self.builder.ins().iadd_imm_s(available, -(cost as i64)))
        } else {
            None
        };
        if target.framed() != credit.is_some()
            || (matches!(demand, Admission::Reserved) && target.literals.is_some())
        {
            return Err(internal_error("inconsistent private frame admission"));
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
        let mut inputs = self.child_inputs(site, credit, target.environment, cancel)?;
        abi::adapt_inputs(
            &mut self.builder,
            &self.compilation.plans[site.target].entry,
            &mut inputs,
            Supply::Material(passed),
        );
        let call = self.builder.ins().call(function, &inputs);
        self.mark_call(call, Transition::Private(site.pc as u32));
        let [bits, terminal] = *self
            .builder
            .inst_results(call)
            .first_chunk()
            .expect("private results");
        if COUNT_PRIVATE_ENTRIES {
            self.count_child();
        }
        if target.framed() {
            return Ok(Some([bits, terminal]));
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
        // A leaf can fail only with a native trap. Preserve the actual
        // parent for publication and send the child's origin on this exit.
        let failed = abi::leaf_failed(&mut self.builder, terminal);
        let fault = self.miss_block();
        let done = self.builder.create_block();
        self.builder.ins().brif(failed, fault, &[], done, &[]);
        self.builder.switch_to_block(fault);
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
        let status = abi::high_word(&mut self.builder, terminal);
        self.terminal_failure(pc, status, origin)?;
        self.builder.switch_to_block(done);
        self.commit_machine_root(result, bits)?;
        self.commit_machine_scalars(result, bits)?;
        self.retire_staged()
    }

    // Only a private success carries a live root in the result register.
    // A published child commits its root through Runtime instead.
    fn commit_machine_root(
        &mut self,
        result: JitSlot,
        bits: ir::Value,
    ) -> Result<(), BackendCompileError> {
        if let JitSlot::Root(dst) | JitSlot::Group(_, Some(dst)) = result {
            self.store_root(dst, bits)?;
        }
        Ok(())
    }

    // Grouped scalar words stay in the caller's disjoint stack area
    // through both private and published returns.
    fn commit_machine_scalars(
        &mut self,
        result: JitSlot,
        bits: ir::Value,
    ) -> Result<(), BackendCompileError> {
        match result {
            JitSlot::Empty | JitSlot::Root(_) => Ok(()),
            JitSlot::Scalar(dst) => self.write_bits(dst, bits),
            JitSlot::Group(..) => {
                let out = self.result_address(result);
                self.load_result(result, out)
            }
        }
    }

    fn complete_child(
        &mut self,
        pc: usize,
        result: JitSlot,
        [bits, terminal]: [ir::Value; 2],
    ) -> Result<(), BackendCompileError> {
        let ordinary = self.builder.create_block();
        let publish = self.builder.create_block();
        self.builder.set_cold_block(publish);
        self.builder
            .ins()
            .brif(terminal, publish, &[], ordinary, &[]);

        self.builder.switch_to_block(publish);
        let terminal = abi::runtime_control(&mut self.builder, terminal);
        // Published references are read from their original rooted source.
        // On failure all result types can carry an expanded trap origin.
        let reply = if matches!(result, JitSlot::Scalar(_)) {
            bits
        } else {
            // Private machine edges run on 64-bit targets only. finish
            // borrows this address synchronously, on success alone.
            let success = if matches!(result, JitSlot::Group(..)) {
                self.result_address(result)
            } else {
                self.builder.ins().iconst(types::I64, 0)
            };
            let failed = abi::high_word(&mut self.builder, terminal);
            self.builder.ins().select(failed, bits, success)
        };
        self.finish_child(pc, terminal, reply)?;
        let completed = self.builder.create_block();
        self.builder.ins().jump(completed, &[]);

        self.builder.switch_to_block(ordinary);
        // Only this edge guarantees the caller root base is still live.
        self.commit_machine_root(result, bits)?;
        // A core can defer the entire suffix until a stateful transfer
        // or its C adapter. A standalone entry has no adapter.
        if !self.private_outgoing {
            self.clear_outgoing()?;
        }
        self.builder.ins().jump(completed, &[]);
        self.builder.switch_to_block(completed);
        self.commit_machine_scalars(result, bits)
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
        environment: Option<abi::Environment>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ir::Value>, BackendCompileError> {
        let captures = if environment.is_some() {
            Default::default()
        } else {
            self.captures(site.captures)?
        };
        let body = self
            .bodies
            .get(site.target)
            .and_then(Option::as_ref)
            .ok_or_else(|| internal_error("unknown direct target"))?;
        let implicit = environment.unwrap_or_default();
        if implicit.refs + captures.refs.len() + usize::from(site.args.roots) != body.ref_count {
            return Err(internal_error("inconsistent direct root arity"));
        }
        self.flow.check_group(site.result, body.group_result)?;
        let mut inputs = abi::inputs(body, self.vmctx, credit, environment);
        if let Some(env) = environment {
            let source = site
                .captures
                .ok_or_else(|| internal_error("missing closure environment"))?;
            if credit.is_some()
                || env.refs != usize::from(source.refs)
                || env.scalars != usize::from(source.scalars)
            {
                return Err(internal_error("inconsistent direct closure environment"));
            }
            let owner = self.load_root(source.receiver)?;
            let roots = self
                .builder
                .ins()
                .iadd_imm_u(owner, i64::from(heap::HEADER));
            let scalars = self.builder.ins().iadd_imm_u(roots, (env.refs * 8) as i64);
            inputs.extend([roots, scalars]);
        }
        if credit.is_some() {
            self.publish_roots(site.pc)?;
            let roots = self.roots();
            let top = self
                .builder
                .ins()
                .iadd_imm_s(roots, i64::from(site.args.ref_base) * 8);
            let root_count = if EXECUTION_CANCELLATION {
                body.refs.len() + body.outgoing_refs
            } else {
                body.refs.len()
            };
            self.populate_roots(site, top, root_count, &captures.refs, cancel)?;
            inputs.extend([top, self.push_child(site)]);
        } else {
            inputs.extend(captures.refs);
            self.root_arguments(site.args, &mut inputs)?;
        }
        self.bind_scalars(
            site,
            body,
            implicit.scalars,
            &captures.scalars,
            |_, value| {
                inputs.push(value);
                Ok(())
            },
        )?;
        if credit.is_none() && body.scalar_receiver {
            let first = 1 + body.ref_count;
            inputs[first] = self.pack_scalar(body.slots[0], inputs[first]);
            inputs[1..=first].rotate_right(1);
        }
        if body.group_result.is_some() {
            inputs.push(self.result_address(site.result));
        }
        Ok(inputs)
    }

    // Deferred operands name their original definitions. Other arguments
    // may have been staged before a later expression mutated their source.
    fn root_arguments(
        &mut self,
        args: CallArgs,
        inputs: &mut Vec<ir::Value>,
    ) -> Result<(), BackendCompileError> {
        for index in 0..args.roots {
            check_cancel(self.cancel)?;
            inputs.push(self.root_input(args, index)?);
        }
        Ok(())
    }

    fn push_child(&mut self, site: &DirectCall) -> ir::Value {
        let flags = MemFlagsData::trusted();
        let previous = self.pending_depth();
        let sites = self.header_word(self.runtime, offset_of!(JitBanks, sites));
        // Publication capacity guarantees a free PC word. A verified word
        // start fits u32, independently of the host pointer width.
        let offset = self.builder.ins().ishl_imm_u(previous, 2);
        let address = self.builder.ins().iadd(sites, offset);
        let pc = self.builder.ins().iconst(types::I32, site.pc as i64);
        self.builder.ins().store(flags, pc, address, 0);
        self.builder.ins().iadd_imm_u(previous, 1)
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
        if args > roots {
            return Err(internal_error("invalid direct root window"));
        }
        // Roots already in place need no moves. A capture prefix shifts
        // every user argument and requires its original local source.
        let sources = site.args.deferred_roots(&self.flow.body.ssa.operands);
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
