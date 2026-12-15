//! Compact call ABI for native scalar staging, rooted banks, and self-tail restart.

use super::{
    BodyLowering, Ingress, import_callback,
    numeric::{Exit, Operand},
    scalar_type,
};
use crate::{
    internal_error,
    jit::compact::{
        banks::bank_word,
        check_cancel,
        plan::{InlineLoop, inline_ends},
    },
};
use cranelift_codegen::ir::{
    self, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, condcodes::IntCC, types,
};
use cranelift_frontend::{FunctionBuilder, Variable};

use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::ValueType},
    inline::{Input, MAX_STEPS, Right, Step},
    jit::{
        InlineArgs, InlineBody, InlineCall, JIT_STATUS_TAIL, JitBody, JitCapacity, JitVmCtx,
        PollSite, ScalarArguments, ScalarTerminator,
    },
};
use std::{
    mem::{offset_of, size_of},
    ops::Range,
};

const SCALAR_BYTES: usize = size_of::<u64>();

pub(super) struct CallLowering<'a> {
    pub(super) credit: ir::Value,
    ssa: Option<&'a ScalarArguments>,
    values: Vec<Variable>,
    restarted: Variable,
    signature: ir::SigRef,
    param_count: usize,
    outgoing_scalars: usize,
    stack: Option<ir::StackSlot>,
    result: Option<ir::StackSlot>,
}

impl<'a> CallLowering<'a> {
    pub(super) fn new(
        builder: &mut FunctionBuilder<'_>,
        pointer: ir::Type,
        credit: ir::Value,
        body: &'a JitBody,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        if body.outgoing_scalars > i32::MAX as usize / SCALAR_BYTES {
            return Err(internal_error(
                "Compact JIT call area exceeds CLIF stack slot range",
            ));
        }
        let ssa = body.arguments.as_deref();
        let types = ssa.map_or(&[][..], |ssa| ssa.types.as_slice());
        let mut values = Vec::with_capacity(types.len());
        for &ty in types {
            check_cancel(cancel)?;
            values.push(builder.declare_var(scalar_type(ty)?));
        }
        // Initialize once at ABI entry. Ordinary back edges carry this fact unchanged.
        let restarted = builder.declare_var(types::I8);
        let initial = builder.ins().iconst(types::I8, 0);
        builder.def_var(restarted, initial);
        Ok(Self {
            ssa,
            values,
            restarted,
            credit,
            // Runtime, Compact word PC, staged scalars and output.
            signature: import_callback(builder, [pointer; 4], types::I32),
            param_count: body.param_count,
            outgoing_scalars: body.outgoing_scalars,
            stack: None,
            result: None,
        })
    }

    /// Each successor parameter has a distinct home. A branch can
    /// supply both arms before selecting one without clobbering inputs.
    pub(super) fn transfer(
        &self,
        builder: &mut FunctionBuilder<'_>,
        block: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let Some(ssa) = self.ssa else { return Ok(()) };
        let start = ssa.transfers.partition_point(|&(pred, ..)| pred < block);
        for &(pred, src, dst) in &ssa.transfers[start..] {
            if pred != block {
                break;
            }
            check_cancel(cancel)?;
            let value = builder.use_var(self.values[src]);
            builder.def_var(self.values[dst], value);
        }
        Ok(())
    }

    pub(super) fn stack(&mut self, builder: &mut FunctionBuilder<'_>) -> ir::StackSlot {
        *self
            .stack
            .get_or_insert_with(|| stack_words(builder, self.outgoing_scalars))
    }
}

fn stack_words(builder: &mut FunctionBuilder<'_>, words: usize) -> ir::StackSlot {
    debug_assert!(words > 0);
    builder.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (words * SCALAR_BYTES) as u32,
        SCALAR_BYTES.trailing_zeros() as u8,
    ))
}

fn demand(site: &InlineCall) -> Option<u64> {
    JitCapacity::demand(site.depth.into(), 0, inline_ends(site))
}

pub(super) fn capacity(
    builder: &mut FunctionBuilder<'_>,
    available: ir::Value,
    demand: u64,
) -> ir::Value {
    let balance = builder.ins().iadd_imm_s(available, -(demand as i64));
    fits(builder, balance)
}

pub(super) fn fits(builder: &mut FunctionBuilder<'_>, balance: ir::Value) -> ir::Value {
    let guards = builder
        .ins()
        .band_imm_s(balance, JitCapacity::GUARDS as i64);
    builder.ins().icmp_imm_u(IntCC::Equal, guards, 0)
}

impl BodyLowering<'_> {
    pub(super) fn capture_argument(
        &mut self,
        pc: usize,
        src: u32,
    ) -> Result<(), BackendCompileError> {
        let ssa = self
            .calls
            .ssa
            .ok_or_else(|| internal_error("missing scalar arguments"))?;
        let at = ssa
            .captures
            .binary_search_by_key(&pc, |&(origin, _)| origin)
            .map_err(|_| internal_error("missing argument definition"))?;
        let id = ssa.captures[at].1;
        let value = self.read_as(src, ssa.types[id])?;
        self.builder.def_var(self.calls.values[id], value);
        Ok(())
    }

    pub(super) fn arguments(
        &self,
        pc: usize,
        count: usize,
    ) -> Result<Range<usize>, BackendCompileError> {
        if count == 0 {
            return Ok(0..0);
        }
        let ssa = self
            .calls
            .ssa
            .ok_or_else(|| internal_error("missing scalar arguments"))?;
        let at = ssa
            .calls
            .binary_search_by_key(&pc, |&(origin, _)| origin)
            .map_err(|_| internal_error("missing scalar call arguments"))?;
        let range = &ssa.calls[at].1;
        if range.len() != count {
            return Err(internal_error("incorrect scalar argument count"));
        }
        Ok(range.clone())
    }

    pub(super) fn argument_bits(&mut self, operand: usize) -> ir::Value {
        let ssa = self.calls.ssa.expect("resolved scalar arguments");
        let id = ssa.operands[operand];
        let value = self.builder.use_var(self.calls.values[id]);
        self.pack_scalar(ssa.types[id], value)
    }

    pub(super) fn spill_arguments(
        &mut self,
        pc: usize,
        base: usize,
        count: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        for (i, operand) in self.arguments(pc, count)?.enumerate() {
            check_cancel(cancel)?;
            let bits = self.argument_bits(operand);
            self.store_argument(base + i, bits)?;
        }
        Ok(())
    }

    pub(super) fn stage(&mut self, outgoing: u32, src: u32) -> Result<(), BackendCompileError> {
        let (ty, value) = self.read(src)?;
        let bits = self.pack_scalar(ty, value);
        self.store_argument(outgoing as usize, bits)
    }

    fn store_argument(
        &mut self,
        outgoing: usize,
        bits: ir::Value,
    ) -> Result<(), BackendCompileError> {
        if outgoing >= self.calls.outgoing_scalars {
            return Err(internal_error("unknown Compact JIT outgoing scalar slot"));
        }
        let stack = self.calls.stack(&mut self.builder);
        self.builder
            .ins()
            .stack_store(self.pointer, bits, stack, (outgoing * SCALAR_BYTES) as i32);
        Ok(())
    }

    pub(super) fn call(
        &mut self,
        pc: usize,
        arg_base: u32,
        arg_count: usize,
        result: Option<u32>,
        self_tail: bool,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let arg_base = arg_base as usize;
        if arg_base > self.calls.outgoing_scalars
            || arg_count > self.calls.outgoing_scalars - arg_base
        {
            return Err(internal_error("invalid Compact JIT scalar call window"));
        }
        if self_tail && (arg_count != self.calls.param_count || self.outgoing_refs.end != 0) {
            return Err(internal_error("invalid Compact JIT self-tail frame"));
        }
        let out = self.result_address();
        let args = if arg_count == 0 {
            // A non-null, aligned empty snapshot distinguishes this call
            // from one using the Runtime banks.
            out
        } else {
            let stack = self.calls.stack(&mut self.builder);
            self.builder
                .ins()
                .stack_addr(self.pointer, stack, (arg_base * SCALAR_BYTES) as i32)
        };
        let status = if self_tail {
            self.tail_call(pc, args, out, cancel)?
        } else {
            self.invoke_call(pc, args, out)
        };
        self.resume(status)?;
        self.load_scalar_result(result, out)
    }

    /// Substitute a call only if the exact invocation admitted all its
    /// logical frames. A miss stages the original snapshot in a cold block.
    /// The caller has not published a result, even on arithmetic overflow.
    pub(super) fn inline_call(
        &mut self,
        site: &InlineCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let miss = self.try_inline(site)?;
        self.recover(miss, |this| this.original_call(site, cancel))
    }

    fn try_inline(&mut self, site: &InlineCall) -> Result<ir::Block, BackendCompileError> {
        if site.depth == 0 {
            return Err(internal_error("missing Compact JIT inline depth"));
        }
        let miss = self.miss_block();
        if self.region.is_none() {
            // Credit is a lower bound for this activation. Only this invocation's
            // original call can raise a depth error or grow the banks on a miss.
            let admitted = match demand(site) {
                Some(request) => capacity(&mut self.builder, self.calls.credit, request),
                None => self.builder.ins().iconst(types::I8, 0),
            };
            self.require(admitted, miss);
        }
        match &site.args {
            InlineArgs::Snapshot { sources, count } => {
                let args = sources
                    .get(..usize::from(*count))
                    .ok_or_else(|| internal_error("invalid inline arity"))?;
                let (ty, value) = self.inline_value(site, miss, |this, index| {
                    let slot = args
                        .get(usize::from(index))
                        .ok_or_else(|| internal_error("unknown inline parameter"))?;
                    this.read(u32::from(*slot))
                })?;
                self.write(
                    site.result()
                        .ok_or_else(|| internal_error("missing scalar result"))?,
                    ty,
                    value,
                )?;
            }
            InlineArgs::Banks(args) => self.bank_value(site, args, miss)?,
        }
        Ok(miss)
    }

    fn original_call(
        &mut self,
        site: &InlineCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match &site.args {
            InlineArgs::Snapshot { sources, count } => {
                for (index, &src) in sources[..usize::from(*count)].iter().enumerate() {
                    self.stage(index as u32, u32::from(src))?;
                }
                self.call(
                    site.pc as usize,
                    0,
                    usize::from(*count),
                    site.result(),
                    false,
                    cancel,
                )
            }
            InlineArgs::Banks(args) => {
                if let InlineBody::Fresh { pc, stage, src, .. } = site.body {
                    self.stage_bank(stage, src)?;
                    self.effect(pc as usize, [None, None], None)?;
                }
                self.stage_sources(
                    &args.sources,
                    args.root_sources.into(),
                    [args.ref_base, args.scalar_base],
                    None,
                )?;
                self.call_with_banks(site.pc as usize, site.result())
            }
        }
    }

    // Successful inline results stay on their own back edge. The first
    // miss transfers at the call, with the current prefix already complete.
    pub(super) fn inline_loop(
        &mut self,
        body: &JitBody,
        head: usize,
        path: InlineLoop<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let InlineLoop {
            before,
            site,
            after,
            latch,
        } = path;
        let locals = body.local_refs;
        let block = &body.blocks[head];
        self.instructions(before, locals, cancel)?;
        let miss = self.try_inline(site)?;
        self.instructions(after, locals, cancel)?;
        self.terminator(&block.terminator, cancel)?;

        // Enter at the call, not at the start of its iteration. Prepare
        // before staging. The callback owns its original poll and PC.
        self.builder.switch_to_block(miss);
        self.prepare_outgoing()?;
        self.original_call(site, cancel)?;
        self.instructions(after, locals, cancel)?;
        let restart = if before.is_empty() {
            miss
        } else {
            self.miss_block()
        };
        let end = if let Some(index) = latch {
            let end = &body.blocks[index];
            let taken = self.miss_block();
            self.redirect(&block.terminator, index, taken, cancel)?;
            self.builder.switch_to_block(taken);
            self.instructions(&end.instructions, locals, cancel)?;
            end
        } else {
            block
        };
        self.redirect(&end.terminator, head, restart, cancel)?;
        if restart != miss {
            self.builder.switch_to_block(restart);
            self.instructions(before, locals, cancel)?;
            self.builder.ins().jump(miss, &[]);
        }
        Ok(())
    }

    // Reuse the normal latch lowering, including increment checks and
    // the exact back-edge cancellation site. Only its successor changes.
    fn redirect(
        &mut self,
        end: &ScalarTerminator,
        index: usize,
        to: ir::Block,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let original = self.blocks[index];
        self.blocks[index] = to;
        let result = self.terminator(end, cancel);
        self.blocks[index] = original;
        result
    }

    pub(super) fn stage_sources(
        &mut self,
        sources: &[u32],
        refs: usize,
        bases: [u32; 2],
        snapshot: Option<u32>,
    ) -> Result<(), BackendCompileError> {
        if sources.is_empty() {
            return Ok(());
        }
        let (roots, scalars) = sources
            .split_at_checked(refs)
            .ok_or_else(|| internal_error("invalid root count"))?;
        if !roots.is_empty() {
            // Reconstruct the call from the published local words. The
            // fallback is outside private expansion. Its arguments need
            // no live SSA copies across the fast edge.
            let base = self.roots();
            for (i, &src) in roots.iter().enumerate() {
                let word = bank_word(&mut self.builder, base, src)?;
                self.store_word(base, bases[0] + i as u32, word)?;
            }
        }
        for (i, &src) in scalars.iter().enumerate() {
            if let Some(first) = snapshot {
                self.stage(first + i as u32, src)?;
            } else {
                self.stage_bank(bases[1] + i as u32, src)?;
            }
        }
        Ok(())
    }

    pub(super) fn inline_value(
        &mut self,
        site: &InlineCall,
        miss: ir::Block,
        param: impl Fn(&mut Self, u16) -> Result<(ValueType, ir::Value), BackendCompileError>,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let InlineBody::Scalar { value, .. } = &site.body else {
            return Err(internal_error("field in numeric call"));
        };
        let (steps, result) = value
            .computation()
            .ok_or_else(|| internal_error("managed inline operation in scalar projection"))?;
        let mut values = [None; MAX_STEPS];
        if steps.len() > MAX_STEPS {
            return Err(internal_error("too many inline operations"));
        }
        let resolve =
            |this: &mut Self, values: &[Option<(ValueType, ir::Value)>], input| match input {
                Input::Param(index) => param(this, index),
                Input::Step(i) => values
                    .get(usize::from(i))
                    .copied()
                    .flatten()
                    .ok_or_else(|| internal_error("invalid inline use before definition")),
            };
        for (i, &step) in steps.iter().enumerate() {
            let value = match step {
                Step::Constant { ty, bits } => {
                    let bits = self.builder.ins().iconst(types::I64, bits as i64);
                    (ty, self.unpack_scalar(ty, bits)?)
                }
                Step::Numeric { op, lhs, rhs } => {
                    let lhs = Operand::Value(resolve(self, &values, lhs)?);
                    let rhs = match rhs {
                        Some(Right::Input(v)) => Some(Operand::Value(resolve(self, &values, v)?)),
                        Some(Right::Immediate(n)) => Some(Operand::Immediate(n)),
                        None => None,
                    };
                    self.numeric(Exit::Miss(miss), op, lhs, rhs)?
                }
            };
            values[i] = Some(value);
        }
        let value = resolve(self, &values, result)?;
        // Every guard and checked operation above can still miss to the
        // original call, which polls for itself. Only the successful leaf
        // polls here, before publishing its result or retiring any roots.
        if EXECUTION_CANCELLATION {
            self.poll(PollSite::Instruction(site.pc as usize));
        }
        Ok(value)
    }

    // All outgoing calls complete synchronously. One result word suffices
    // even when a function mixes snapshots, banked and direct calls.
    pub(super) fn result_address(&mut self) -> ir::Value {
        let slot = *self
            .calls
            .result
            .get_or_insert_with(|| stack_words(&mut self.builder, 1));
        self.builder.ins().stack_addr(self.pointer, slot, 0)
    }

    pub(super) fn load_scalar_result(
        &mut self,
        result: Option<u32>,
        out: ir::Value,
    ) -> Result<(), BackendCompileError> {
        if let Some(dst) = result {
            let bits = self
                .builder
                .ins()
                .load(types::I64, MemFlagsData::trusted(), out, 0);
            self.write_bits(dst, bits)?;
        }
        Ok(())
    }

    pub(super) fn call_with_banks(
        &mut self,
        pc: usize,
        result: Option<u32>,
    ) -> Result<(), BackendCompileError> {
        let out = self.result_address();
        // Null selects Runtime's staged banks, never the scalar self-tail route.
        let args = self.builder.ins().iconst(self.pointer, 0);
        let status = self.invoke_call(pc, args, out);
        self.resume(status)?;
        self.load_scalar_result(result, out)
    }

    fn invoke_call(&mut self, pc: usize, args: ir::Value, out: ir::Value) -> ir::Value {
        // Materialize the callback only on the route that invokes it.
        // Otherwise an indirect target stays live across successful loops.
        let function = self.header_word(self.vmctx, offset_of!(JitVmCtx, call));
        let pc = self.builder.ins().iconst(self.pointer, pc as i64);
        // The callback owns call safepoints and can grow Scratch. Non-null
        // scalar pointers address this native frame, not the ABI ingress window.
        self.invoke(
            self.calls.signature,
            function,
            &[self.runtime, pc, args, out],
        )
    }

    // The first restart selects the current body, publishes pending callers
    // and marks the surviving frame for traces. The image stays pinned and
    // a verified scalar-only frame cannot acquire a managed Guard.
    fn tail_call(
        &mut self,
        pc: usize,
        args: ir::Value,
        out: ir::Value,
        cancel: &CancellationToken,
    ) -> Result<ir::Value, BackendCompileError> {
        let select = self.builder.create_block();
        let restart = self.builder.create_block();
        let ordinary = self.builder.create_block();
        let resumed = self.builder.use_var(self.calls.restarted);
        if EXECUTION_CANCELLATION {
            let poll = self.builder.create_block();
            self.builder.ins().brif(resumed, poll, &[], select, &[]);
            self.builder.switch_to_block(poll);
            self.poll(PollSite::Instruction(pc));
            self.builder.ins().jump(restart, &[]);
        } else {
            self.builder.ins().brif(resumed, restart, &[], select, &[]);
        }
        self.builder.switch_to_block(select);
        let status = self.invoke_call(pc, args, out);
        let tail = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::Equal, status, i64::from(JIT_STATUS_TAIL));
        self.builder.ins().brif(tail, restart, &[], ordinary, &[]);
        self.builder.switch_to_block(restart);
        let yes = self.builder.ins().iconst(types::I8, 1);
        self.builder.def_var(self.calls.restarted, yes);
        // Only the scalar SSA homes are live on restart. Each later
        // effect stages its own inputs before exposing them to Runtime.
        for index in 0..self.calls.param_count {
            check_cancel(cancel)?;
            let (ty, var) = self.slots[index];
            let value = self.parameter(Ingress::Bank(args), index, ty)?;
            self.builder.def_var(var, value);
        }
        let entry = self.block(0)?;
        self.builder.ins().jump(entry, &[]);
        self.builder.switch_to_block(ordinary);
        Ok(status)
    }
}
