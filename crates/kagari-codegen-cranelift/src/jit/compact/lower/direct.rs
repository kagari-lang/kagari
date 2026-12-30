//! Private calls use machine arguments. Only a child that can expose
//! its frame borrows the caller's outgoing Scratch area.

use super::{BodyLowering, call::capacity, check_cancel};
use crate::{
    internal_error,
    jit::compact::{
        abi,
        banks::clear_words,
        plan::{Call, Plan},
    },
};
use cranelift_codegen::ir::{
    self, GlobalValueData, InstBuilder, MemFlagsData, condcodes::IntCC, types,
};
use cranelift_module::{FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::physical::call::{Admission, Handoff, Input},
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    heap,
    jit::{
        COUNT_PRIVATE_ENTRIES, CallArgs, CallSite, CallTarget, ClosureDispatch, Constructor,
        DirectCall, JitBanks, JitBody, JitCapacity, JitClosureRow, JitLeafBinding, JitSlot,
        JitTrapOrigin, JitVmCtx,
        directory::{self, DIRECT_PAGES, PAGE_SIZE, RADIX_BITS, TOP_SHIFT, WIDTH},
        origins::Transition,
        working::WorkingSet,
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
        module: &mut impl Module,
        function: &mut ir::Function,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut imports = BTreeMap::new();
        for (_, route) in &plan.calls {
            check_cancel(cancel)?;
            imports
                .entry(route.0.id)
                .or_insert_with(|| module.declare_func_in_func(route.0.id, function));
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

enum PageIndex {
    Fixed(usize),
    Dynamic(ir::Value),
}

impl BodyLowering<'_> {
    fn fallback_call(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let replay = |this: &mut Self| this.replay(site.pc, site.args, site.result, false, cancel);
        let slot = match site.slot {
            Some(slot) if self.plan.direct_heap => slot,
            _ => return replay(self),
        };
        // The evaluated operands carry the stable slot's signature even
        // when this compilation does not contain the selected body.
        let miss = self.miss_block();
        let table = self.binding_table(offset_of!(JitVmCtx, bindings), miss)?;
        // Fold both offsets here, including when CLIF optimization is off.
        let index = slot.index() / PAGE_SIZE;
        let page = if index < DIRECT_PAGES {
            let offset = index * size_of::<usize>();
            let address = self.builder.ins().iadd_imm_u(table, offset as i64);
            self.binding_page(address)
        } else {
            self.high_page(table, PageIndex::Fixed(index), miss)
        };
        let offset = (slot.index() % PAGE_SIZE) * size_of::<JitLeafBinding>();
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
        // An interface slot proves the semantic result, not whether the
        // selected leaf takes a reply pointer. Root and group destinations
        // both need Runtime to reconcile the independently chosen transports.
        let (receiver, ancestor, method) = match (site.target, site.result) {
            (
                CallTarget::Interface {
                    receiver,
                    ancestor,
                    method,
                    ..
                },
                JitSlot::Empty | JitSlot::Scalar(_),
            ) if self.plan.direct_heap => (receiver, ancestor, method),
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
            MemFlagsData::trusted().with_readonly(true),
            self.vmctx,
            offset as i32,
        );
        self.require(table, miss);
        let credit = self.calls.credit()?;
        // Test only the machine lane after spending one credit. Both zero
        // and INACTIVE leave its guard set; RETAINED has exactly one.
        let balance = self.builder.ins().iadd_imm_s(credit, -(1 << 16));
        let guard = self
            .builder
            .ins()
            .band_imm_s(balance, (JitCapacity::MACHINE & JitCapacity::GUARDS) as i64);
        let allowed = self.builder.ins().icmp_imm_u(IntCC::Equal, guard, 0);
        self.require(allowed, miss);
        Ok(table)
    }

    // A high page can have an absent path at any level. The low pages
    // always have initialized slots, including on an empty page.
    fn binding_page(&mut self, address: ir::Value) -> ir::Value {
        self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted().with_readonly(true),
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
        let lookup = self.header_word(self.vmctx, offset_of!(JitVmCtx, method_slot));
        self.require(lookup, miss);
        let rows = self.header_word(self.vmctx, offset_of!(JitVmCtx, method_rows));
        let application =
            self.builder
                .ins()
                .load(types::I32, MemFlagsData::trusted(), boxed, heap::AUX as i32);
        let ancestor = self.builder.ins().iconst(types::I32, i64::from(ancestor));
        let ordinal = self.builder.ins().iconst(types::I32, i64::from(ordinal));
        let signature = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer, types::I32, types::I32, types::I32],
            self.pointer,
        );
        let slot = self.invoke(signature, lookup, &[rows, application, ancestor, ordinal]);
        // No binding address is formed for a Native row, even after the
        // adopted slot directory grows beyond the old installation.
        let named = self.builder.ins().icmp_imm_s(IntCC::NotEqual, slot, -1);
        self.require(named, miss);
        Ok(self.indexed_binding(table, slot, miss))
    }

    // A reused unit keeps its guard tag across adoptions. Only the actor
    // knows which selection its live tagged instances actually retained.
    pub(super) fn current_closure_tag(&mut self, tag: ir::Value, miss: ir::Block) -> ir::Value {
        let slot = self.builder.ins().uextend(self.pointer, tag);
        let count = self.header_word(self.runtime, offset_of!(JitBanks, closure_row_count));
        let valid = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThan, slot, count);
        self.require(valid, miss);
        let rows = self.header_word(self.runtime, offset_of!(JitBanks, closure_rows));
        let offset = self
            .builder
            .ins()
            .imul_imm_u(slot, size_of::<JitClosureRow>() as i64);
        let row = self.builder.ins().iadd(rows, offset);
        let actual = self.header_word(row, offset_of!(JitClosureRow, image));
        self.require(actual, miss);
        let image = self.header_word(self.vmctx, offset_of!(JitVmCtx, closure_image));
        let current = self.builder.ins().icmp(IntCC::Equal, actual, image);
        // The schedule never emits an arm for the untagged sentinel.
        let untagged = self.builder.ins().iconst(types::I32, 0);
        self.builder.ins().select(current, tag, untagged)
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
        let binding = self.indexed_binding(table, slot, miss);
        let actual = self.builder.ins().load(
            types::I32,
            MemFlagsData::trusted().with_readonly(true),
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

    fn high_page(&mut self, mut table: ir::Value, page: PageIndex, miss: ir::Block) -> ir::Value {
        for shift in (0..=TOP_SHIFT).rev().step_by(RADIX_BITS as usize) {
            let address = match page {
                PageIndex::Fixed(index) => {
                    let offset = directory::branch(index, shift) * size_of::<usize>();
                    self.builder.ins().iadd_imm_u(table, offset as i64)
                }
                PageIndex::Dynamic(index) => {
                    let digit = self.builder.ins().ushr_imm_u(index, i64::from(shift));
                    let index = if shift == TOP_SHIFT {
                        self.builder.ins().iadd_imm_u(digit, DIRECT_PAGES as i64)
                    } else {
                        self.builder.ins().band_imm_u(digit, (WIDTH - 1) as i64)
                    };
                    let offset = self
                        .builder
                        .ins()
                        .imul_imm_u(index, size_of::<usize>() as i64);
                    self.builder.ins().iadd(table, offset)
                }
            };
            table = self.binding_page(address);
            self.require(table, miss);
        }
        table
    }

    fn indexed_binding(&mut self, table: ir::Value, slot: ir::Value, miss: ir::Block) -> ir::Value {
        let index = self
            .builder
            .ins()
            .ushr_imm_u(slot, i64::from(PAGE_SIZE.trailing_zeros()));
        let low = self.continuation();
        let high = self.continuation();
        let join = self.continuation();
        self.builder.append_block_param(join, self.pointer);
        let direct =
            self.builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, index, DIRECT_PAGES as i64);
        self.builder.ins().brif(direct, low, &[], high, &[]);
        self.enter_local(high);
        let page = self.high_page(table, PageIndex::Dynamic(index), miss);
        self.builder.ins().jump(join, &[page.into()]);
        self.enter_local(low);
        let page_offset = self
            .builder
            .ins()
            .imul_imm_u(index, size_of::<usize>() as i64);
        let address = self.builder.ins().iadd(table, page_offset);
        let page = self.binding_page(address);
        self.builder.ins().jump(join, &[page.into()]);
        self.enter_local(join);
        let page = self.builder.block_params(join)[0];
        let within = self.builder.ins().band_imm_u(slot, (PAGE_SIZE - 1) as i64);
        let offset = self
            .builder
            .ins()
            .imul_imm_u(within, size_of::<JitLeafBinding>() as i64);
        self.builder.ins().iadd(page, offset)
    }

    // Fast and platform calls have fixed, already allocated outgoing areas.
    // No SP adjustment occurs between this test and the call instruction.
    fn stack_fits(&mut self, bound: ir::Value) -> ir::Value {
        let limit = self.header_word(self.vmctx, offset_of!(JitVmCtx, stack_limit));
        let sp = self.builder.ins().get_stack_pointer(self.pointer);
        let below = self.builder.ins().icmp(IntCC::UnsignedLessThan, sp, limit);
        let available = self.builder.ins().isub(sp, limit);
        let short = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThan, available, bound);
        let refused = self.builder.ins().bor(below, short);
        self.builder.ins().icmp_imm_u(IntCC::Equal, refused, 0)
    }

    pub(super) fn child_fits(
        &mut self,
        target: FuncId,
        available: ir::Value,
        need: u64,
    ) -> Result<ir::Value, BackendCompileError> {
        let table = self
            .compilation
            .stack_table
            .ok_or_else(|| internal_error("missing private stack table"))?;
        let symbol = self.module.declare_data_in_func(table, self.builder.func);
        if let GlobalValueData::Symbol { colocated, .. } =
            &mut self.builder.func.global_values[symbol]
        {
            *colocated = false;
        }
        let base = self.builder.ins().symbol_value(self.pointer, symbol);
        let offset = i64::from(target.as_u32()) * 4;
        let slot = self.builder.ins().iadd_imm_u(base, offset);
        let bound =
            self.builder
                .ins()
                .uload32(MemFlagsData::trusted().with_readonly(true), slot, 0);
        let fits = self.stack_fits(bound);
        let ready = capacity(&mut self.builder, available, need);
        Ok(self.builder.ins().band(ready, fits))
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
            MemFlagsData::trusted().with_readonly(true),
            binding,
            offset_of!(JitLeafBinding, function) as i32,
        );
        self.require(function, miss);
        if self.output.maps().is_some() {
            let peak = self.header_word(self.vmctx, offset_of!(JitVmCtx, binding_stack_bound));
            self.require(peak, miss);
            let fits = self.stack_fits(peak);
            self.require(fits, miss);
        }
        self.poll_call(site.pc)?;
        let (receiver, env) = match prefix {
            LeafPrefix::Ordinary(receiver) => (receiver, None),
            LeafPrefix::Closure(owner) => {
                // The checked tag and signature select the leaf. The live
                // receiver supplies its own immutable capture bases.
                let count = self.builder.ins().uload16(
                    self.pointer,
                    MemFlagsData::trusted(),
                    owner,
                    heap::AUX as i32,
                );
                let offset = self.builder.ins().ishl_imm_u(count, 3);
                let roots = self.builder.ins().iadd_imm_u(owner, heap::HEADER as i64);
                let scalars = self.builder.ins().iadd(roots, offset);
                (None, Some((roots, scalars)))
            }
        };
        // A boxed scalar and a reference use the same leading word.
        let refs = usize::from(receiver.is_some()) + usize::from(site.args.roots);
        let operands = &self.flow.body.ssa.operands;
        let user = self.arguments(site.args.scalars)?;
        let first = user.start;
        let shape = Handoff::import(
            env.is_some(),
            refs,
            user.len(),
            matches!(site.result, JitSlot::Group(..)),
        );
        let signature = abi::core_signature(
            self.module,
            shape,
            |index| {
                let ty = self
                    .flow
                    .body
                    .value_type(
                        *operands
                            .get(first + index)
                            .ok_or_else(|| internal_error("missing scalar argument"))?,
                    )
                    .ok_or_else(|| internal_error("invalid scalar argument"))?;
                Ok(ty)
            },
            self.cancel,
        )?;
        let mut inputs = Vec::new();
        for input in shape.inputs() {
            check_cancel(self.cancel)?;
            inputs.push(match input {
                Input::Context => self.vmctx,
                Input::CaptureRoots => env.expect("borrowed prefix").0,
                Input::CaptureScalars => env.expect("borrowed prefix").1,
                Input::Root(0) if receiver.is_some() => receiver.expect("receiver"),
                Input::Root(i) => {
                    self.root_input(site.args, (i - usize::from(receiver.is_some())) as u16)?
                }
                Input::Scalar(i) => self.argument(first + i)?.1,
                Input::Reply => self.result_address(site.result),
                _ => return Err(internal_error("invalid imported handoff")),
            });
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
        let indirect = group.signature.filter(|_| self.plan.direct_heap);
        if indirect.is_none()
            && !group
                .arms
                .iter()
                .any(|site| self.plan.route(site).is_some())
        {
            return self.ordinary_call(call, cancel);
        }
        let miss = self.miss_block();
        let done = self.builder.create_block();
        // A live tagged receiver pins its defining unit. Local arms depend
        // on that unit and indirect leaves use the active group's tag and
        // signature. Neither terminal route can allocate or publish a frame,
        // so both can borrow the original captures across adoptions.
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
        let mut current = None;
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
            // The first framed candidate dominates the remaining tests.
            // Terminal routes always compare the original definition tag.
            let tag = if route.0.framed() {
                *current.get_or_insert_with(|| self.current_closure_tag(actual, miss))
            } else {
                actual
            };
            let hit =
                self.builder
                    .ins()
                    .icmp_imm_u(IntCC::Equal, tag, i64::from(captures.dispatch_tag));
            self.builder.ins().brif(hit, matched, &[], next, &[]);
            self.enter_local(matched);
            if let Some(words) = self.route(site, route, miss, cancel, site.pc)? {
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
            self.enter_local(next);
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
            self.enter_local(exit);
            let words = *self
                .builder
                .block_params(exit)
                .first_chunk()
                .expect("child return");
            self.complete_child(call.pc as usize, call.result, words)?;
            self.builder.ins().jump(done, &[]);
        }
        self.enter_local(miss);
        self.ordinary_call(call, cancel)?;
        self.builder.ins().jump(done, &[]);
        self.enter_local(done);
        Ok(())
    }

    pub(super) fn direct(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let key = site.pc;
        let route = self.plan.route(site);
        // The shared graph keys different copies of a recursive call
        // separately. Its physical frame still uses the original word.
        let local;
        let site = if self.flow.body.ssa.working.scope(site.pc).is_some() {
            local = DirectCall {
                pc: WorkingSet::word(site.pc),
                ..site.clone()
            };
            &local
        } else {
            site
        };
        let Some(route) = route else {
            self.prepare_outgoing()?;
            return self.fallback_call(site, cancel);
        };
        let miss = self.miss_block();
        if let Some(words) = self.route(site, route, miss, cancel, key)? {
            self.complete_child(site.pc, site.result, words)?;
        }
        if matches!(route.1, Admission::Reserved) {
            return Ok(());
        }
        // Only a framed local call can fail admission here. That core has
        // no leaf export. Replay the evaluated arguments at the original PC.
        self.recover(miss, |this| {
            this.replay(site.pc, site.args, site.result, false, cancel)
        })
    }

    /// No failure after a machine call can replay the original call.
    /// Only calls with a pending frame need the shared return path.
    fn route(
        &mut self,
        site: &DirectCall,
        route: &Call,
        miss: ir::Block,
        cancel: &CancellationToken,
        key: usize,
    ) -> Result<Option<[ir::Value; 2]>, BackendCompileError> {
        let Call(target, demand) = *route;
        let function = self.direct_calls.imports[&target.id];
        let credit = if let Admission::Check { need, cost } = demand {
            let available = self.admission_credit(site.target)?;
            let ready = self.child_fits(target.id, available, need)?;
            self.require(ready, miss);
            Some(self.builder.ins().iadd_imm_s(available, -(cost as i64)))
        } else {
            None
        };
        if target.framed() != credit.is_some() {
            return Err(internal_error("inconsistent private frame admission"));
        }
        self.poll_call(key)?;
        let inputs = self.child_inputs(site, credit, target.handoff, None, cancel)?;
        let call = self.builder.ins().call(function, &inputs);
        if let Some(maps) = self.output.maps() {
            maps.direct(
                self.builder.func,
                call,
                Some(Transition::Private(site.pc as u32)),
                target.id,
                credit.is_some(),
            );
        }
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
        let failed = abi::failed(&mut self.builder, terminal);
        let fault = self.miss_block();
        let done = self.continuation();
        self.builder.ins().brif(failed, fault, &[], done, &[]);
        self.enter_local(fault);
        let origin = JitTrapOrigin::encode(
            match target {
                LeafTarget::Local(index) => JitBody::runtime_origin(self.bodies, index),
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
                MemFlagsData::trusted().with_readonly(true),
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
        self.enter_local(done);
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
        let ordinary = self.continuation();
        let completed = self.continuation();
        let publish = self.miss_block();
        self.builder
            .ins()
            .brif(terminal, publish, &[], ordinary, &[]);

        self.enter_local(publish);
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
        self.builder.ins().jump(completed, &[]);

        self.enter_local(ordinary);
        // Only this edge guarantees the caller root base is still live.
        self.commit_machine_root(result, bits)?;
        // A core can defer the entire suffix until a stateful transfer
        // or its C adapter. A standalone entry has no adapter.
        if !self.private_outgoing {
            self.clear_outgoing()?;
        }
        self.builder.ins().jump(completed, &[]);
        self.enter_local(completed);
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

    /// A total private call cannot expose a transition. Its poll belongs
    /// to the successful exit. The residual path enters the original call.
    pub(super) fn probe(
        &mut self,
        site: &DirectCall,
        view: Option<(usize, Constructor)>,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let Some(Call(target, Admission::Reserved)) = self.plan.route(site) else {
            return Err(BackendCompileError::unsupported(
                "unavailable private decision",
            ));
        };
        // Schedule reserves only unframed targets.
        debug_assert!(!target.framed());
        let function = self.direct_calls.imports[&target.id];
        let inputs = self.child_inputs(site, None, target.handoff, view, cancel)?;
        let call = self.builder.ins().call(function, &inputs);
        if let Some(maps) = self.output.maps() {
            maps.direct(self.builder.func, call, None, target.id, false);
        }
        if COUNT_PRIVATE_ENTRIES {
            self.count_child();
        }
        let bits = self.builder.inst_results(call)[0];
        self.commit_machine_scalars(site.result, bits)
    }

    fn child_inputs(
        &mut self,
        site: &DirectCall,
        credit: Option<ir::Value>,
        handoff: Handoff,
        view: Option<(usize, Constructor)>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ir::Value>, BackendCompileError> {
        let body = self
            .bodies
            .get(site.target)
            .and_then(Option::as_ref)
            .ok_or_else(|| internal_error("unknown direct target"))?;
        self.flow.check_group(site.result, body.group_result)?;
        let environment = handoff.environment.unwrap_or_default();
        let captures = if handoff.environment.is_some() {
            Default::default()
        } else {
            self.captures(site.captures)?
        };
        let prefix = environment.scalars + captures.scalars.len();
        let roots = environment.refs + captures.refs.len();
        let operands = self.arguments(site.args.scalars)?;
        if roots + usize::from(site.args.roots) != body.ref_count
            || prefix + operands.len() != body.param_count
        {
            return Err(internal_error("inconsistent direct arity"));
        }
        let mut inputs = Vec::new();
        let mut bases = None;
        for input in handoff.inputs() {
            check_cancel(cancel)?;
            inputs.push(match input {
                Input::Context => self.vmctx,
                Input::Credit => credit.expect("admitted frame"),
                Input::RootBase => {
                    self.publish_roots(site.pc)?;
                    let base = self.roots();
                    let top = self
                        .builder
                        .ins()
                        .iadd_imm_s(base, i64::from(site.args.ref_base) * 8);
                    self.populate_roots(site, top, body.refs.len(), &captures.refs, cancel)?;
                    top
                }
                Input::Depth => self.push_child(site),
                Input::CaptureRoots => {
                    let source = site
                        .captures
                        .ok_or_else(|| internal_error("missing closure environment"))?;
                    if environment.refs != usize::from(source.refs)
                        || environment.scalars != usize::from(source.scalars)
                    {
                        return Err(internal_error("inconsistent closure environment"));
                    }
                    let owner = self.load_root(source.receiver)?;
                    let base = self
                        .builder
                        .ins()
                        .iadd_imm_u(owner, i64::from(heap::HEADER));
                    bases = Some(base);
                    base
                }
                Input::CaptureScalars => self.builder.ins().iadd_imm_u(
                    bases.expect("closure prefix"),
                    (environment.refs * 8) as i64,
                ),
                Input::Root(i) if let Some((_, arg)) = view.filter(|(pos, _)| *pos == i) => {
                    self.field_argument(arg.args.scalars)?
                }
                Input::Root(i) => match captures.refs.get(i) {
                    Some(&word) => word,
                    None => self.root_input(site.args, (i - roots) as u16)?,
                },
                Input::Receiver => self.argument_bits(operands.start)?,
                Input::Scalar(i) => {
                    let expected = body.slots[i];
                    if let Some(&word) = captures.scalars.get(i) {
                        abi::unpack_scalar(&mut self.builder, expected, word)?
                    } else {
                        let (actual, value) = self.argument(operands.start + i - prefix)?;
                        if actual != expected {
                            return Err(internal_error("mismatched direct scalar parameter"));
                        }
                        value
                    }
                }
                Input::Reply => self.result_address(site.result),
            });
        }
        Ok(inputs)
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
