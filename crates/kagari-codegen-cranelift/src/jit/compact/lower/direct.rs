//! Same-image direct calls overlap the caller's outgoing area with the
//! child's Scratch frame. The result stays in registers until publication.
use super::{BodyLowering, call::capacity, check_cancel, import_callback};
use crate::{
    internal_error,
    jit::compact::{
        abi,
        banks::{bank_word, clear_words},
        plan::{Call, Plan},
    },
};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_module::{FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::FrameExposure, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    heap,
    jit::{DirectCall, JitBanks, JitCapacity, JitSlot, JitVmCtx},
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

/// A child that can publish may invalidate both root addresses.
struct Child {
    roots: ir::Value,
    top: ir::Value,
    inputs: Vec<ir::Value>,
}

impl BodyLowering<'_> {
    fn fallback_call(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.stage_sources(
            &site.sources,
            site.params[0].into(),
            site.bases,
            site.snapshot.map(|inputs| inputs.base),
        )?;
        let result = match site.result {
            JitSlot::Scalar(slot) => Some(slot),
            _ => None,
        };
        if let Some(inputs) = site.snapshot {
            if site.sources.is_empty() {
                self.spill_arguments(inputs, site.params[1].into(), cancel)?;
            }
            self.call(
                site.pc,
                inputs.base,
                usize::from(site.params[1]),
                result,
                false,
                cancel,
            )
        } else {
            self.call_with_banks(site.pc, result)
        }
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
        // the lease. Even a hit needs one logical frame in route(),
        // which retained and observed callers never receive.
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
            return self.expand(site, parent.miss, parent.path, false, cancel);
        }
        let Some(route) = self.direct_calls.plan.route(site) else {
            self.prepare_outgoing()?;
            return self.fallback_call(site, cancel);
        };
        let miss = self.miss_block();
        let call = |this: &mut Self| {
            if let Some(words) = this.route(site, route, miss, cancel)? {
                this.complete_child(site, words)?;
            }
            Ok(())
        };
        if let Call::Machine(_, _, Some(partial)) = route {
            let slow = self.miss_block();
            let enough = capacity(&mut self.builder, self.calls.credit, partial.need);
            self.require(enough, slow);
            self.expand(site, slow, Some(&partial.path), false, cancel)?;
            self.recover(slow, call)?;
        } else {
            call(self)?;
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
        let available = self.calls.credit;
        let (target, demand) = match *route {
            Call::Expand { need, defer_entry } => {
                let ready = capacity(&mut self.builder, available, need);
                self.require(ready, miss);
                self.expand(site, miss, None, defer_entry, cancel)?;
                return Ok(None);
            }
            Call::Machine(target, demand, _) => (target, demand),
        };
        let function = self.direct_calls.imports[&target.id];
        let flags = MemFlagsData::trusted();
        let cost = JitCapacity::demand(1, 1, site.consumed)
            .ok_or_else(|| internal_error("invalid child displacement"))?;
        let ready = capacity(&mut self.builder, available, demand);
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
        self.require(ready, miss);
        let credit = self.builder.ins().iadd_imm_s(available, -(cost as i64));
        let frame = self.child_inputs(site, credit, target, cancel)?;
        if target.exposure == FrameExposure::DuringCall {
            self.push_child(site, frame.top);
        }
        let call = self.builder.ins().call(function, &frame.inputs);
        let [bits, terminal] = *self
            .builder
            .inst_results(call)
            .first_chunk()
            .expect("private results");
        self.count_child();
        if target.exposure == FrameExposure::DuringCall {
            return Ok(Some([bits, terminal, frame.roots]));
        }

        // The child cannot observe or change the pending chain. On a
        // terminal fault its admitted PC word is still free. Materialize
        // it before Runtime inspects this arm's exact child and origin.
        let failed = abi::status(&mut self.builder, terminal);
        let fault = self.miss_block();
        let done = self.builder.create_block();
        self.builder.ins().brif(failed, fault, &[], done, &[]);
        self.builder.switch_to_block(fault);
        self.push_child(site, frame.top);
        self.finish_child(terminal, bits)?;
        self.builder.ins().jump(done, &[]);
        self.builder.switch_to_block(done);
        if let JitSlot::Scalar(dst) = site.result {
            self.write_bits(dst, bits)?;
        }
        self.retire_staged()?;
        Ok(None)
    }

    /// The third word remains opaque until the pending and status checks
    /// prove that Runtime did not move or publish this caller's roots.
    fn complete_child(
        &mut self,
        site: &DirectCall,
        [bits, terminal, roots]: [ir::Value; 3],
    ) -> Result<(), BackendCompileError> {
        let pending = self.header_word(self.runtime, offset_of!(JitBanks, pending));
        // Every pending entry consumed one logical credit (at most 15 bits).
        // A stateful transfer consumed the chain, so only publication makes
        // the decrement underflow into the status half of the private word.
        let previous = self.builder.ins().iadd_imm_s(pending, -1);
        let state = self.builder.ins().bor(terminal, previous);
        let finish = abi::status(&mut self.builder, state);
        let ordinary = self.builder.create_block();
        let publish = self.builder.create_block();
        self.builder.set_cold_block(publish);
        self.builder.ins().brif(finish, publish, &[], ordinary, &[]);

        self.builder.switch_to_block(publish);
        // Published references are read from their original rooted source.
        let scalar = if matches!(site.result, JitSlot::Scalar(_)) {
            bits
        } else {
            self.builder.ins().iconst(types::I64, 0)
        };
        self.finish_child(terminal, scalar)?;
        let completed = self.builder.create_block();
        self.builder.ins().jump(completed, &[]);

        self.builder.switch_to_block(ordinary);
        // Only this edge guarantees the caller root base is still live.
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
        credit: ir::Value,
        target: abi::Target,
        cancel: &CancellationToken,
    ) -> Result<Child, BackendCompileError> {
        // Keep the caller's rooted receiver current for fault recovery.
        self.publish_copies()?;
        let roots = self.roots();
        // Both complete ends were admitted. Each empty user window
        // starts at its caller's outgoing base, even with captures.
        let top = self
            .builder
            .ins()
            .iadd_imm_s(roots, i64::from(site.bases[0]) * 8);
        // A register entry reads evaluated arguments directly. A pointer
        // entry needs a contiguous snapshot only on this physical edge.
        let args = if site.params[1] != 0
            && site.sources.is_empty()
            && !(site.snapshot.is_some() && target.words.is_some())
        {
            if let Some(inputs) = site.snapshot {
                self.spill_arguments(inputs, site.params[1].into(), cancel)?;
                let stack = self.calls.stack(&mut self.builder);
                let offset = i32::try_from(u64::from(inputs.base) * 8)
                    .map_err(|_| internal_error("direct snapshot offset"))?;
                self.builder.ins().stack_addr(self.pointer, stack, offset)
            } else {
                let bank = self.scalar_bank();
                self.builder
                    .ins()
                    .iadd_imm_s(bank, i64::from(site.bases[1]) * 8)
            }
        } else {
            self.scalar_stage()
        };
        let (captured_refs, captured_scalars) = match site.captures {
            Some(inputs) => self.captures(inputs)?,
            None => (Vec::new(), Vec::new()),
        };
        let inputs = self.populate(
            site,
            credit,
            target,
            [top, args],
            [&captured_refs, &captured_scalars],
        )?;
        Ok(Child { roots, top, inputs })
    }

    fn push_child(&mut self, site: &DirectCall, top: ir::Value) {
        let flags = MemFlagsData::trusted();
        let previous = self.header_word(self.runtime, offset_of!(JitBanks, pending));
        let sites = self.header_word(self.runtime, offset_of!(JitBanks, sites));
        // Depth admission guarantees a free PC word. A verified word
        // start fits u32, independently of the host pointer width.
        let offset = self.builder.ins().ishl_imm_u(previous, 2);
        let address = self.builder.ins().iadd(sites, offset);
        let pc = self.builder.ins().iconst(types::I32, site.pc as i64);
        self.builder.ins().store(flags, pc, address, 0);
        let pending = self.builder.ins().iadd_imm_u(previous, 1);
        self.set_banks(site, pending, top);
    }

    fn populate(
        &mut self,
        site: &DirectCall,
        credit: ir::Value,
        target: abi::Target,
        banks: [ir::Value; 2],
        captures: [&[ir::Value]; 2],
    ) -> Result<Vec<ir::Value>, BackendCompileError> {
        let mut inputs = target.inputs(self.vmctx, credit);
        let arity = usize::from(site.params[1]) + captures[1].len();
        if let Some(n) = target.words {
            if usize::from(n) != arity {
                return Err(internal_error("inconsistent direct scalar arity"));
            }
        } else {
            inputs.push(banks[1]);
        }
        let body = self
            .bodies
            .get(site.target)
            .and_then(Option::as_ref)
            .ok_or_else(|| internal_error("unknown direct target"))?;
        let roots = if EXECUTION_CANCELLATION {
            usize::from(site.extents[0])
        } else {
            body.local_refs
        };
        if usize::from(site.extents[1]) > DirectCall::SCALAR_STAGE {
            return Err(internal_error("invalid direct scalar extent"));
        }
        let snapshot = if target.words.is_some()
            && site.sources.is_empty()
            && let Some(inputs) = site.snapshot
        {
            Some(self.arguments(inputs, arity)?)
        } else {
            None
        };
        let mut sources = site.sources.iter();
        for bank in 0..2 {
            let prefix = captures[bank];
            let args = usize::from(site.params[bank]) + prefix.len();
            let limit = if bank == 0 { roots } else { arity };
            if args > limit || limit > usize::from(site.extents[bank]) {
                return Err(internal_error("invalid direct argument window"));
            }
            let registers = bank == 1 && target.words.is_some();
            // Already staged parameters need no instructions. Closure
            // arguments follow captures and must come from exact sources.
            if !prefix.is_empty() && site.sources.is_empty() && args != prefix.len() {
                return Err(internal_error("unstaged closure argument"));
            }
            if registers || !prefix.is_empty() || !site.sources.is_empty() {
                for i in 0..args {
                    let value = if let Some(&capture) = prefix.get(i) {
                        capture
                    } else if let Some(range) = &snapshot {
                        self.argument_bits(range.start + i)
                    } else if site.sources.is_empty() {
                        bank_word(&mut self.builder, banks[bank], i as u32)?
                    } else {
                        let src = *sources
                            .next()
                            .ok_or_else(|| internal_error("missing deferred argument"))?;
                        if bank == 0 {
                            self.load_root(src)?
                        } else {
                            self.read_bits(src)?
                        }
                    };
                    if registers {
                        inputs.push(value);
                    } else {
                        self.store_word(banks[bank], i as u32, value)?;
                    }
                }
            }
            if bank == 0 {
                clear_words(&mut self.builder, banks[0], args as u32..limit as u32)?;
            }
        }
        if sources.next().is_some() {
            return Err(internal_error("excess deferred argument"));
        }
        Ok(inputs)
    }

    fn set_banks(&mut self, site: &DirectCall, pending: ir::Value, roots: ir::Value) {
        let flags = MemFlagsData::trusted();
        self.builder.ins().store(
            flags,
            pending,
            self.runtime,
            offset_of!(JitBanks, pending) as i32,
        );
        if site.bases[0] != 0 {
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
        terminal: ir::Value,
        scalar: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let signature = *self.direct_calls.finish.get_or_insert_with(|| {
            import_callback(
                &mut self.builder,
                [self.pointer, types::I64, types::I64],
                types::I32,
            )
        });
        let function = self.header_word(self.vmctx, offset_of!(JitVmCtx, finish));
        let status = self.invoke(signature, function, &[self.runtime, terminal, scalar]);
        self.resume(status)
    }
}
