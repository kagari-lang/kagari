//! Same-image direct calls overlap the caller's outgoing area with the
//! child's Scratch frame. The result stays in registers until publication.
use super::{BodyLowering, call::capacity, check_cancel};
use crate::{
    internal_error,
    jit::compact::{
        abi,
        plan::{Call, Plan},
    },
};
use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, Signature, condcodes::IntCC, types,
};
use cranelift_module::{FuncId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    heap,
    jit::{DirectCall, JitBanks, JitCapacity, JitSlot, JitVmCtx},
};
use std::{collections::BTreeMap, mem::offset_of};

pub(super) struct DirectCalls {
    plan: Plan,
    imports: BTreeMap<FuncId, ir::FuncRef>,
    pub(super) expanded: bool,
    finish: Option<ir::SigRef>,
}

impl DirectCalls {
    pub(super) fn new(
        plan: Plan,
        module: &mut impl Module,
        function: &mut ir::Function,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut imports = BTreeMap::new();
        let mut expanded = false;
        for (_, route) in &plan.calls {
            check_cancel(cancel)?;
            match route {
                Call::Expand(_) => expanded = true,
                Call::Machine(target, _) => {
                    imports
                        .entry(target.id)
                        .or_insert_with(|| module.declare_func_in_func(target.id, function));
                }
            }
        }
        Ok(Self {
            plan,
            imports,
            expanded,
            finish: None,
        })
    }
}

/// The root addresses are usable on return only if the child is still pending.
struct Child {
    roots: ir::Value,
    inputs: Vec<ir::Value>,
}

impl BodyLowering<'_> {
    fn private_outgoing(&self) -> bool {
        self.direct_calls
            .plan
            .core
            .is_some_and(|target| target.root_prefix.is_some())
    }

    // Initialize before reconstructing any operands. Clearing at the
    // callback itself could discard a just-restored argument.
    pub(super) fn prepare_outgoing(&mut self) -> Result<(), BackendCompileError> {
        debug_assert!(self.region.is_none());
        if self.private_outgoing() {
            self.clear_outgoing()?;
        }
        Ok(())
    }

    // Private expansions neither stage additional physical roots nor
    // expose a deferred outgoing window.
    pub(super) fn retire_inline(&mut self) -> Result<(), BackendCompileError> {
        if self.region.is_some() || self.direct_calls.plan.deferred_roots {
            return Ok(());
        }
        self.clear_outgoing()
    }

    fn fallback_call(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.stage_sources(&site.sources, site.params[0], site.bases, site.snapshot)?;
        let result = match site.result {
            JitSlot::Scalar(slot) => Some(slot),
            _ => None,
        };
        if let Some(offset) = site.snapshot {
            self.call(
                site.pc,
                offset,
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
            return self.expand(site, parent.miss, cancel);
        }
        let Some(route) = self.direct_calls.plan.route(site) else {
            self.prepare_outgoing()?;
            return self.fallback_call(site, cancel);
        };
        let miss = self.miss_block();
        if let Some(words) = self.route(site, route, miss, cancel)? {
            self.complete_child(site, words)?;
        }
        self.recover(miss, |this| this.fallback_call(site, cancel))
    }

    /// No failure after a machine call can replay the original call.
    /// Successful private expansions have already committed their result.
    fn route(
        &mut self,
        site: &DirectCall,
        route: Call,
        miss: ir::Block,
        cancel: &CancellationToken,
    ) -> Result<Option<[ir::Value; 3]>, BackendCompileError> {
        let available = self.calls.credit;
        let (target, demand) = match route {
            Call::Expand(need) => {
                let ready = capacity(&mut self.builder, available, need);
                self.require(ready, miss);
                self.expand(site, miss, cancel)?;
                return Ok(None);
            }
            Call::Machine(target, demand) => (target, demand),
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
        let frame = self.enter_child(site, credit, target)?;
        let call = self.builder.ins().call(function, &frame.inputs);
        let results = self.builder.inst_results(call);
        Ok(Some([results[0], results[1], frame.roots]))
    }

    /// The third word remains opaque until the pending and status checks
    /// prove that Runtime did not move or publish this caller's roots.
    fn complete_child(
        &mut self,
        site: &DirectCall,
        [bits, terminal, roots]: [ir::Value; 3],
    ) -> Result<(), BackendCompileError> {
        let flags = MemFlagsData::trusted();
        let offset = offset_of!(JitVmCtx, direct_entries) as i32;
        let count = self
            .builder
            .ins()
            .load(types::I64, flags, self.vmctx, offset);
        let count = self.builder.ins().iadd_imm_u(count, 1);
        self.builder.ins().store(flags, count, self.vmctx, offset);
        let pending = self.builder.ins().load(
            self.pointer,
            flags,
            self.runtime,
            offset_of!(JitBanks, pending) as i32,
        );
        // A stateful transfer consumes the entire pending chain. A
        // later nested call restores zero before returning here.
        let published = self.builder.ins().icmp_imm_u(IntCC::Equal, pending, 0);
        let published = self.builder.ins().uextend(types::I32, published);
        // This private call links to an exact generated body. Only its
        // verified Returns produce a zero status. On any other exit,
        // Runtime owns publication of the failure, even for a low PC of 0.
        let status = abi::status(&mut self.builder, terminal);
        let finish = self.builder.ins().bor(status, published);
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
        let previous = self.builder.ins().iadd_imm_s(pending, -1);
        self.set_banks(site, previous, roots);
        if let JitSlot::Root(dst) = site.result {
            self.store_root(dst, bits)?;
        }
        if self.private_outgoing() {
            // A public or already published caller must return a clean
            // window. Only a still pending caller can defer this clear.
            let clean = self.builder.create_block();
            self.builder.set_cold_block(clean);
            self.builder
                .ins()
                .brif(previous, completed, &[], clean, &[]);
            self.builder.switch_to_block(clean);
        }
        self.clear_outgoing()?;
        self.builder.ins().jump(completed, &[]);
        self.builder.switch_to_block(completed);
        if let JitSlot::Scalar(dst) = site.result {
            self.write_bits(dst, bits)?;
        }
        Ok(())
    }

    fn enter_child(
        &mut self,
        site: &DirectCall,
        credit: ir::Value,
        target: abi::Target,
    ) -> Result<Child, BackendCompileError> {
        let flags = MemFlagsData::trusted();
        let roots = self.roots();
        // Both complete ends were admitted. Each empty user window
        // starts at its caller's outgoing base, even with captures.
        let top = self
            .builder
            .ins()
            .iadd_imm_s(roots, i64::from(site.bases[0]) * 8);
        // Non-adjacent arguments already have an exact snapshot. Borrow
        // its prefix for ingress only, even when it aliases the next stage.
        let args = if site.params[1] != 0 && site.sources.is_empty() {
            if let Some(first) = site.snapshot {
                let stack = self.calls.stack(&mut self.builder);
                let offset = i32::try_from(u64::from(first) * 8)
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
        let previous = self.builder.ins().load(
            self.pointer,
            flags,
            self.runtime,
            offset_of!(JitBanks, pending) as i32,
        );
        let sites = self.builder.ins().load(
            self.pointer,
            flags,
            self.runtime,
            offset_of!(JitBanks, sites) as i32,
        );
        // Depth admission guarantees a free PC word. A verified word
        // start fits u32, independently of the host pointer width.
        let offset = self.builder.ins().ishl_imm_u(previous, 2);
        let address = self.builder.ins().iadd(sites, offset);
        let pc = self.builder.ins().iconst(types::I32, site.pc as i64);
        self.builder.ins().store(flags, pc, address, 0);
        let pending = self.builder.ins().iadd_imm_u(previous, 1);
        self.set_banks(site, pending, top);
        Ok(Child { roots, inputs })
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
        let roots = usize::from(target.root_prefix.unwrap_or(site.extents[0]));
        let zero = self.builder.ins().iconst(types::I64, 0);
        let mut sources = site.sources.iter();
        for bank in 0..2 {
            let count = site.params[bank];
            let end = site.extents[bank];
            let prefix = captures[bank];
            let limit = if bank == 0 { roots } else { arity };
            if usize::from(count) + prefix.len() > limit
                || limit > usize::from(end)
                || usize::from(end) > DirectCall::BANK_LIMIT
            {
                return Err(internal_error("invalid direct argument window"));
            }
            for i in 0..limit {
                let value = if let Some(&capture) = prefix.get(i) {
                    capture
                } else if i >= usize::from(count) + prefix.len() {
                    zero
                } else if site.sources.is_empty() {
                    if !prefix.is_empty() {
                        return Err(internal_error("unstaged closure argument"));
                    }
                    if bank == 1 && target.words.is_some() {
                        inputs.push(self.bank_word(banks[1], i as u32)?);
                    }
                    continue;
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
                if bank == 1 && target.words.is_some() {
                    inputs.push(value);
                } else {
                    // Child indices (including its scalar stage) are never
                    // definitions of the suspended caller's local roots.
                    self.store_word(banks[bank], i as u32, value)?;
                }
            }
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
            let mut sig = Signature::new(self.builder.func.signature.call_conv);
            sig.params
                .extend([self.pointer, types::I64, types::I64].map(AbiParam::new));
            sig.returns.push(AbiParam::new(types::I32));
            self.builder.import_signature(sig)
        });
        let function = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, finish) as i32,
        );
        let call = self.builder.ins().call_indirect(
            signature,
            function,
            &[self.runtime, terminal, scalar],
        );
        let status = self.builder.inst_results(call)[0];
        self.resume(status)
    }
}
