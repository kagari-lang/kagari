//! Same-image direct calls overlap the caller's outgoing area with the
//! child's Scratch frame. Only the ABI result word lives on the stack.
use super::{BodyLowering, call::capacity, check_cancel};
use crate::{internal_error, jit::compact::Target};
use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, Signature, condcodes::IntCC, types,
};
use cranelift_module::Module;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::{DirectCall, JitBanks, JitBody, JitCapacity, JitInstruction, JitVmCtx};
use std::{collections::BTreeMap, mem::offset_of, slice};

#[derive(Default)]
pub(super) struct DirectCalls {
    entries: BTreeMap<usize, (ir::FuncRef, Option<u32>)>,
    finish: Option<ir::SigRef>,
}

impl DirectCalls {
    pub(super) fn new(
        body: &JitBody,
        targets: &[Option<Target>],
        module: &mut impl Module,
        function: &mut ir::Function,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut calls = Self::default();
        if !targets.is_empty() {
            for instruction in body.blocks.iter().flat_map(|b| &b.instructions) {
                check_cancel(cancel)?;
                let sites = match instruction {
                    JitInstruction::Direct(site) => slice::from_ref(site.as_ref()),
                    JitInstruction::Dispatch(group) => group.as_ref(),
                    _ => continue,
                };
                for site in sites {
                    let Some(Some(target)) = targets.get(site.target) else {
                        continue;
                    };
                    calls.entries.entry(site.target).or_insert_with(|| {
                        (
                            module.declare_func_in_func(target.id, function),
                            target.literals,
                        )
                    });
                }
            }
        }
        Ok(calls)
    }
}

/// The bank addresses are usable on return only if the child is still pending.
struct Child {
    parent: [ir::Value; 2],
    child: [ir::Value; 2],
    out: ir::Value,
}

impl BodyLowering<'_> {
    pub(super) fn fallback_call(
        &mut self,
        site: &DirectCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.stage_sources(&site.sources, site.params[0], site.bases, site.snapshot)?;
        if let Some(offset) = site.snapshot {
            self.call(
                site.pc,
                offset,
                usize::from(site.params[1]),
                site.result,
                false,
                cancel,
            )
        } else {
            self.call_with_banks(site.pc, site.result)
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
            .any(|site| self.direct_calls.entries.contains_key(&site.target))
        {
            return self.fallback_call(first, cancel);
        }
        let miss = self.builder.create_block();
        let done = self.builder.create_block();
        self.builder.set_cold_block(miss);
        let target = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, closure_target) as i32,
        );
        let active = self.builder.ins().icmp_imm_u(IntCC::NotEqual, target, 0);
        self.require(active, miss);
        let mut sig = Signature::new(self.builder.func.signature.call_conv);
        sig.params.extend([AbiParam::new(self.pointer); 2]);
        sig.returns.push(AbiParam::new(self.pointer));
        let signature = self.builder.import_signature(sig);
        let slot = self
            .builder
            .ins()
            .iconst(self.pointer, i64::from(inputs.receiver));
        let call = self
            .builder
            .ins()
            .call_indirect(signature, target, &[self.runtime, slot]);
        let actual = self.builder.inst_results(call)[0];
        for site in group {
            if !self.direct_calls.entries.contains_key(&site.target) {
                continue;
            }
            let matched = self.builder.create_block();
            let next = self.builder.create_block();
            let hit = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::Equal, actual, site.target as i64);
            self.builder.ins().brif(hit, matched, &[], next, &[]);
            self.builder.switch_to_block(matched);
            self.direct(site, cancel)?;
            self.builder.ins().jump(done, &[]);
            self.builder.switch_to_block(next);
        }
        self.builder.ins().jump(miss, &[]);
        self.builder.switch_to_block(miss);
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
        if self.try_region(site, cancel)? {
            return Ok(());
        }
        let Some(&(function, literals)) = self.direct_calls.entries.get(&site.target) else {
            return self.fallback_call(site, cancel);
        };
        let flags = MemFlagsData::trusted();
        let Some(demand) = JitCapacity::demand(1, 1, site.ends) else {
            return self.fallback_call(site, cancel);
        };
        let cost = JitCapacity::demand(1, 1, site.consumed)
            .ok_or_else(|| internal_error("invalid child displacement"))?;
        let (available, ready) = capacity(&mut self.builder, self.vmctx, demand);
        let slow = self.builder.create_block();
        let fast = self.builder.create_block();
        let join = self.builder.create_block();
        self.builder.set_cold_block(slow);
        // A literal-free intermediate can cross modules without switching
        // tables. Compare with the actual outer table even for local calls.
        if let Some(owner) = literals {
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
            self.require(same, slow);
        }
        self.builder.ins().brif(ready, fast, &[], slow, &[]);
        self.builder.switch_to_block(slow);
        self.fallback_call(site, cancel)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(fast);
        let frame = self.enter_child(site, slow)?;
        let (status, terminal) = self.invoke_child(function, &frame, available, cost);
        let Child {
            parent: [roots, scalars],
            child: [top, _],
            out,
        } = frame;
        let pending = self.builder.ins().load(
            self.pointer,
            flags,
            self.runtime,
            offset_of!(JitBanks, pending) as i32,
        );
        // A stateful transfer consumes the entire pending chain. A
        // later nested call restores zero before returning here.
        let live = self.builder.ins().icmp_imm_u(IntCC::NotEqual, pending, 0);
        let (valid, returned) = self.terminal(site, terminal)?;
        let ok = self.builder.ins().icmp_imm_s(IntCC::Equal, status, 0);
        let success = self.builder.ins().band(live, valid);
        let success = self.builder.ins().band(success, ok);
        let ordinary = self.builder.create_block();
        let publish = self.builder.create_block();
        self.builder.set_cold_block(publish);
        self.builder
            .ins()
            .brif(success, ordinary, &[], publish, &[]);

        self.builder.switch_to_block(publish);
        self.finish_child(status, terminal, out);
        let completed = self.builder.create_block();
        self.builder.ins().jump(completed, &[]);

        self.builder.switch_to_block(ordinary);
        // Only this edge guarantees that both caller bases are still live.
        let previous = self.builder.ins().iadd_imm_s(pending, -1);
        self.set_banks(previous, roots, scalars);
        if let (Some(offset), Some(dst)) = (returned, site.root_result) {
            let address = self.builder.ins().iadd(top, offset);
            let value = self.builder.ins().load(self.pointer, flags, address, 0);
            self.store_root(roots, dst, value)?;
        }
        self.clear_outgoing(roots, site.first_out, site.clear)?;
        self.builder.ins().jump(completed, &[]);
        self.builder.switch_to_block(completed);
        self.load_scalar_result(site.result, out)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(())
    }

    fn enter_child(
        &mut self,
        site: &DirectCall,
        slow: ir::Block,
    ) -> Result<Child, BackendCompileError> {
        let flags = MemFlagsData::trusted();
        let out = self.result_address();
        let roots = self.roots();
        let scalars = self.scalar_bank();
        // Both complete ends were admitted. Each empty user window
        // starts at its caller's outgoing base, even with captures.
        let top = self
            .builder
            .ins()
            .iadd_imm_s(roots, i64::from(site.bases[0]) * 8);
        let local = self
            .builder
            .ins()
            .iadd_imm_s(scalars, i64::from(site.bases[1]) * 8);
        let (captured_refs, captured_scalars) = match site.captures {
            Some(inputs) => self.captures(roots, inputs, slow)?,
            None => (Vec::new(), Vec::new()),
        };
        self.populate(
            site,
            roots,
            [top, local],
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
        self.set_banks(pending, top, local);
        Ok(Child {
            parent: [roots, scalars],
            child: [top, local],
            out,
        })
    }

    fn invoke_child(
        &mut self,
        function: ir::FuncRef,
        frame: &Child,
        available: ir::Value,
        cost: u64,
    ) -> (ir::Value, ir::Value) {
        let flags = MemFlagsData::trusted();
        let local = frame.child[1];
        let out = frame.out;
        let adjusted = self.builder.ins().iadd_imm_s(available, -(cost as i64));
        self.builder.ins().store(
            flags,
            adjusted,
            self.vmctx,
            offset_of!(JitVmCtx, capacity) as i32,
        );
        let call = self.builder.ins().call(function, &[self.vmctx, local, out]);
        let status = self.builder.inst_results(call)[0];
        self.builder.ins().store(
            flags,
            available,
            self.vmctx,
            offset_of!(JitVmCtx, capacity) as i32,
        );
        let offset = offset_of!(JitVmCtx, direct_entries) as i32;
        let count = self
            .builder
            .ins()
            .load(types::I64, flags, self.vmctx, offset);
        let count = self.builder.ins().iadd_imm_u(count, 1);
        self.builder.ins().store(flags, count, self.vmctx, offset);
        let terminal = self.builder.ins().load(
            self.pointer,
            flags,
            self.vmctx,
            offset_of!(JitVmCtx, return_pc) as i32,
        );
        // A child success cannot supply a terminal PC for the parent
        // or a later child that faults before reaching a return.
        let none = self.builder.ins().iconst(self.pointer, -1);
        self.builder.ins().store(
            flags,
            none,
            self.vmctx,
            offset_of!(JitVmCtx, return_pc) as i32,
        );
        (status, terminal)
    }

    fn terminal(
        &mut self,
        site: &DirectCall,
        pc: ir::Value,
    ) -> Result<(ir::Value, Option<ir::Value>), BackendCompileError> {
        let mut valid = None;
        let mut offset = None;
        for &(word, slot) in &site.terminals {
            let matches = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::Equal, pc, i64::from(word));
            valid = Some(if let Some(other) = valid {
                self.builder.ins().bor(other, matches)
            } else {
                matches
            });
            if site.root_result.is_some() {
                let index = slot
                    .filter(|&src| src < u32::from(site.extents[0]))
                    .ok_or_else(|| internal_error("invalid direct return slot"))?;
                let here = self
                    .builder
                    .ins()
                    .iconst(self.pointer, i64::from(index) * 8);
                offset = Some(if let Some(other) = offset {
                    self.builder.ins().select(matches, here, other)
                } else {
                    here
                });
            }
        }
        Ok((
            valid.ok_or_else(|| internal_error("missing direct return"))?,
            offset,
        ))
    }

    fn populate(
        &mut self,
        site: &DirectCall,
        roots: ir::Value,
        banks: [ir::Value; 2],
        captures: [&[ir::Value]; 2],
    ) -> Result<(), BackendCompileError> {
        let zero = self.builder.ins().iconst(types::I64, 0);
        let snapshot = if site.params[1] != 0
            && site.sources.is_empty()
            && let Some(offset) = site.snapshot
        {
            let args = self.calls.stack(&mut self.builder);
            Some((self.builder.ins().stack_addr(self.pointer, args, 0), offset))
        } else {
            None
        };
        let mut sources = site.sources.iter();
        for bank in 0..2 {
            let count = site.params[bank];
            let end = site.extents[bank];
            let prefix = captures[bank];
            if usize::from(count) + prefix.len() > usize::from(end)
                || usize::from(end) > DirectCall::BANK_LIMIT
            {
                return Err(internal_error("invalid direct argument window"));
            }
            for i in 0..end {
                let value = if let Some(&capture) = prefix.get(usize::from(i)) {
                    capture
                } else if usize::from(i) >= usize::from(count) + prefix.len() {
                    zero
                } else if site.sources.is_empty() {
                    // Existing banked arguments already occupy their final
                    // slots. A capture prefix requires fully deferred users.
                    if !prefix.is_empty() {
                        return Err(internal_error("unstaged closure argument"));
                    }
                    let Some((args, first)) = snapshot else {
                        continue;
                    };
                    self.bank_word(args, first + u32::from(i))?
                } else {
                    let src = *sources
                        .next()
                        .ok_or_else(|| internal_error("missing deferred argument"))?;
                    if bank == 0 {
                        self.load_root(roots, src)?
                    } else {
                        self.read_bits(src)?
                    }
                };
                self.store_root(banks[bank], u32::from(i), value)?;
            }
        }
        Ok(())
    }

    fn set_banks(&mut self, pending: ir::Value, roots: ir::Value, scalars: ir::Value) {
        for (value, offset) in [
            (pending, offset_of!(JitBanks, pending)),
            (roots, offset_of!(JitBanks, roots)),
            (scalars, offset_of!(JitBanks, scalars)),
        ] {
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), value, self.runtime, offset as i32);
        }
    }

    fn finish_child(&mut self, status: ir::Value, terminal: ir::Value, out: ir::Value) {
        let signature = *self.direct_calls.finish.get_or_insert_with(|| {
            let mut sig = Signature::new(self.builder.func.signature.call_conv);
            sig.params
                .extend([self.pointer, types::I32, self.pointer, self.pointer].map(AbiParam::new));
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
            &[self.runtime, status, terminal, out],
        );
        let status = self.builder.inst_results(call)[0];
        self.check_status(status);
    }
}
