//! Compact call ABI for native scalar staging, rooted banks, and self-tail restart.

use super::{BodyLowering, Exit, abi, numeric::Operand};
use crate::{
    internal_error,
    jit::compact::{check_cancel, plan::InlineLoop},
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
        CallArgs, CallSite, InlineArgs, InlineBody, InlineCall, JIT_STATUS_TAIL, JitBody,
        JitCapacity, JitSlot, JitVmCtx, PollSite, ScalarSnapshot, ScalarTerminator,
        origins::Transition,
    },
};
use std::mem::{offset_of, size_of};

const SCALAR_BYTES: usize = size_of::<u64>();

pub(super) struct CallLowering {
    credit: Option<ir::Value>,
    banked: bool,
    restarted: Variable,
    signature: Option<ir::SigRef>,
    param_count: usize,
    outgoing_scalars: usize,
    stack: Option<ir::StackSlot>,
    result: Option<ir::StackSlot>,
}

impl CallLowering {
    pub(super) fn credit(&self) -> Result<ir::Value, BackendCompileError> {
        self.credit
            .ok_or_else(|| internal_error("call in an unframed leaf"))
    }

    pub(super) fn new(
        builder: &mut FunctionBuilder<'_>,
        credit: Option<ir::Value>,
        body: &JitBody,
    ) -> Result<Self, BackendCompileError> {
        if body.outgoing_scalars > i32::MAX as usize / SCALAR_BYTES {
            return Err(internal_error(
                "Compact JIT call area exceeds CLIF stack slot range",
            ));
        }
        // Initialize once at ABI entry. Ordinary back edges carry this fact unchanged.
        let restarted = builder.declare_var(types::I8);
        let initial = builder.ins().iconst(types::I8, 0);
        builder.def_var(restarted, initial);
        Ok(Self {
            banked: body.banked(),
            restarted,
            credit,
            signature: None,
            param_count: body.param_count,
            outgoing_scalars: body.outgoing_scalars,
            stack: None,
            result: None,
        })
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
    /// Root-free Runtime calls borrow an explicit snapshot. The private ABI
    /// consumes values directly and never enters this path.
    fn spill_arguments(
        &mut self,
        snapshot: ScalarSnapshot,
        cancel: &CancellationToken,
    ) -> Result<Option<ir::Value>, BackendCompileError> {
        if snapshot.count == 0 {
            return Ok(None);
        }
        let capacity = self.calls.outgoing_scalars;
        let base = usize::from(snapshot.base)
            .checked_sub(self.flow.body.slots.len())
            .filter(|&base| base + usize::from(snapshot.count) <= capacity)
            .ok_or_else(|| internal_error("invalid Compact JIT scalar call window"))?;
        let operands = self.arguments(snapshot)?;
        let stack = *self
            .calls
            .stack
            .get_or_insert_with(|| stack_words(&mut self.builder, capacity));
        // CallLowering::new bounds the entire area in signed byte offsets.
        let offset = |slot: usize| (slot * SCALAR_BYTES) as i32;
        for (i, operand) in operands.enumerate() {
            check_cancel(cancel)?;
            let bits = self.argument_bits(operand)?;
            self.builder
                .ins()
                .stack_store(self.pointer, bits, stack, offset(base + i));
        }
        Ok(Some(self.builder.ins().stack_addr(
            self.pointer,
            stack,
            offset(base),
        )))
    }

    /// A miss and an ordinary call replay the same evaluated arguments.
    /// Only the external adapter chooses physical bank or stack placement.
    pub(super) fn replay(
        &mut self,
        pc: usize,
        args: CallArgs,
        result: JitSlot,
        self_tail: bool,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        if self_tail
            && (usize::from(args.scalars.count) != self.calls.param_count || self.calls.banked)
        {
            return Err(internal_error("invalid Compact JIT self-tail frame"));
        }
        if self.calls.banked {
            self.stage_sources(args)?;
            self.consumer_inputs(args.scalars)?;
            return self.call_with_banks(pc, result);
        }
        let args = self.spill_arguments(args.scalars, cancel)?;
        let out = self.result_address(result);
        // A non-null, aligned empty snapshot distinguishes this call
        // from one using the Runtime banks.
        let args = args.unwrap_or(out);
        let status = if self_tail {
            self.tail_call(pc, args, out, cancel)?
        } else {
            self.invoke_call(pc, args, out)
        };
        self.resume(pc, status)?;
        self.load_result(result, out)
    }

    /// A substitution uses only caller values. Only the current activation
    /// may bypass Runtime, even when no physical storage is available.
    pub(super) fn require_current(&mut self, miss: ir::Block) -> Result<(), BackendCompileError> {
        let current = fits(&mut self.builder, self.calls.credit()?);
        self.require(current, miss);
        Ok(())
    }

    /// A miss stages the original snapshot before any result is published.
    pub(super) fn inline_call(
        &mut self,
        site: &InlineCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        if !self.plan.direct_heap && matches!(site.args, InlineArgs::Banks(_)) {
            self.prepare_outgoing()?;
            return self.original_call(site, cancel);
        }
        let miss = self.try_inline(site)?;
        self.recover(miss, |this| this.original_call(site, cancel))
    }

    fn try_inline(&mut self, site: &InlineCall) -> Result<ir::Block, BackendCompileError> {
        if site.depth == 0 {
            return Err(internal_error("missing Compact JIT inline depth"));
        }
        let miss = self.miss_block();
        if self.region.is_none() {
            self.require_current(miss)?;
        }
        match &site.args {
            InlineArgs::Snapshot(inputs) => {
                let args = self.arguments(*inputs)?;
                let (ty, value) = self.inline_value(site, miss, |this, index| {
                    let operand = args
                        .clone()
                        .nth(usize::from(index))
                        .ok_or_else(|| internal_error("unknown inline parameter"))?;
                    this.argument(operand)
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
        if let InlineBody::Fresh { pc, scalars, .. } = site.body {
            self.consumer_inputs(scalars)?;
            self.effect(pc as usize, [None, None], None)?;
        }
        let inputs = match &site.args {
            InlineArgs::Snapshot(scalars) => CallArgs {
                scalars: *scalars,
                ..CallArgs::default()
            },
            InlineArgs::Banks(args) => args.inputs,
        };
        self.ordinary_call(
            CallSite {
                pc: site.pc,
                args: inputs,
                target: site.target,
                result: site.result().map_or(JitSlot::Empty, JitSlot::Scalar),
                self_tail: false,
            },
            cancel,
        )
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
        let block = &body.blocks[head];
        self.instructions(before, cancel)?;
        let miss = self.try_inline(site)?;
        self.instructions(after, cancel)?;
        self.terminator(head, &block.terminator, cancel)?;

        // Enter at the call, not at the start of its iteration. Prepare
        // before staging. The callback owns its original poll and PC.
        self.builder.switch_to_block(miss);
        self.prepare_outgoing()?;
        self.original_call(site, cancel)?;
        self.instructions(after, cancel)?;
        let end = if let Some(index) = latch {
            let end = &body.blocks[index];
            self.redirect(head, &block.terminator, index, cancel)?;
            self.instructions(&end.instructions, cancel)?;
            end
        } else {
            block
        };
        self.redirect(latch.unwrap_or(head), &end.terminator, head, cancel)?;
        self.instructions(before, cancel)?;
        self.builder.ins().jump(miss, &[]);
        Ok(())
    }

    // Reuse the normal branch and its poll. The clone takes exactly the
    // original parameters. Even an empty prefix must bind them before
    // joining the first miss, which already has the current iteration.
    fn redirect(
        &mut self,
        from: usize,
        end: &ScalarTerminator,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let clone = self.flow.create_block(&mut self.builder, index, cancel)?;
        self.builder.set_cold_block(clone);
        let original = self.flow.blocks[index];
        self.flow.blocks[index] = clone;
        let result = self.terminator(from, end, cancel);
        self.flow.blocks[index] = original;
        result?;
        self.flow.enter(&mut self.builder, index, clone, cancel)
    }

    pub(super) fn stage_sources(&mut self, args: CallArgs) -> Result<(), BackendCompileError> {
        let sources = args.deferred_roots(&self.flow.body.ssa.operands);
        let ref_base = u32::from(args.ref_base);
        if sources.is_empty() {
            return Ok(());
        }
        // The original moves precede the consumer's live mask. Use the
        // evaluated definitions, including a renewed constructor result.
        let base = self.roots();
        for (i, &src) in sources.iter().enumerate() {
            check_cancel(self.cancel)?;
            let word = self.load_root(src)?;
            self.store_word(base, ref_base + i as u32, word)?;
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
                    (ty, abi::unpack_scalar(&mut self.builder, ty, bits)?)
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
            self.poll(PollSite::Instruction(site.pc as usize))?;
        }
        Ok(value)
    }

    // All outgoing calls complete synchronously. Grow this single disjoint
    // area to the widest surviving result before frame layout.
    pub(super) fn result_address(&mut self, result: JitSlot) -> ir::Value {
        let slot = *self
            .calls
            .result
            .get_or_insert_with(|| stack_words(&mut self.builder, 1));
        if let JitSlot::Group(ids, _) = result {
            let size = &mut self.builder.func.sized_stack_slots[slot].size;
            *size = (*size).max((ids.width() * SCALAR_BYTES) as u32);
        }
        self.builder.ins().stack_addr(self.pointer, slot, 0)
    }

    pub(super) fn load_result(
        &mut self,
        result: JitSlot,
        out: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let flags = MemFlagsData::trusted();
        match result {
            JitSlot::Empty | JitSlot::Root(_) => {}
            JitSlot::Scalar(dst) => {
                let bits = self.builder.ins().load(types::I64, flags, out, 0);
                self.write_bits(dst, bits)?;
            }
            JitSlot::Group(ids, _) => {
                self.flow.group_types(ids)?;
                for (index, &dst) in ids.as_slice().iter().enumerate() {
                    let bits = self.builder.ins().load(
                        types::I64,
                        flags,
                        out,
                        (index * SCALAR_BYTES) as i32,
                    );
                    self.write_bits(dst, bits)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn call_with_banks(
        &mut self,
        pc: usize,
        result: JitSlot,
    ) -> Result<(), BackendCompileError> {
        let out = self.result_address(result);
        // Null selects Runtime's staged banks, never the scalar self-tail route.
        let args = self.builder.ins().iconst(self.pointer, 0);
        self.publish_roots(pc)?;
        let status = self.invoke_call(pc, args, out);
        self.resume(pc, status)?;
        self.load_result(result, out)
    }

    fn invoke_call(&mut self, pc: usize, args: ir::Value, out: ir::Value) -> ir::Value {
        // Materialize the callback only on the route that invokes it.
        // Otherwise an indirect target stays live across successful loops.
        let function = self.header_word(self.vmctx, offset_of!(JitVmCtx, call));
        let origin = Transition::Call(pc as u32);
        let pc = self.builder.ins().iconst(self.pointer, pc as i64);
        // The callback owns call safepoints and can grow Scratch. Non-null
        // scalar pointers address this native frame, not the ABI ingress window.
        // Runtime, Compact word PC, staged scalars and output.
        let signature = *self.calls.signature.get_or_insert_with(|| {
            abi::import_callback(
                self.module,
                &mut self.builder,
                [self.pointer; 4],
                types::I32,
            )
        });
        self.transfer(origin, signature, function, &[self.runtime, pc, args, out])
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
            self.poll(PollSite::Instruction(pc))?;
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
        self.reset_depth();
        // Only the scalar SSA homes are live on restart. Each later
        // effect stages its own inputs before exposing them to Runtime.
        for index in 0..self.calls.param_count {
            check_cancel(cancel)?;
            let (ty, var) = self.flow.value(index as u32)?;
            let value = abi::load_parameter(&mut self.builder, args, index, ty)?;
            self.builder.def_var(var, value);
        }
        self.entry()?;
        self.builder.switch_to_block(ordinary);
        Ok(status)
    }
}
