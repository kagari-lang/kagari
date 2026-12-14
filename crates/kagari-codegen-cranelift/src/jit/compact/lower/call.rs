//! Compact call ABI for native scalar staging, rooted banks, and self-tail restart.

use super::{
    BodyLowering,
    numeric::{Exit, Operand},
};
use crate::{internal_error, jit::compact::check_cancel};
use cranelift_codegen::ir::{
    self, AbiParam, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, condcodes::IntCC,
    types,
};
use cranelift_frontend::FunctionBuilder;

use cranelift_module::Module;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    inline::{Input, MAX_STEPS, Right, Step},
    jit::{InlineCall, JIT_STATUS_TAIL, JitVmCtx, ScalarBody},
};
use std::mem::{offset_of, size_of};

const SCALAR_BYTES: usize = size_of::<u64>();

pub(super) struct CallLowering {
    function: ir::Value,
    signature: ir::SigRef,
    param_count: usize,
    outgoing_scalars: usize,
    result_offset: i32,
    stack: Option<ir::StackSlot>,
    banked_result: Option<ir::StackSlot>,
}

impl CallLowering {
    pub(super) fn new(
        builder: &mut FunctionBuilder<'_>,
        module: &impl Module,
        vmctx: ir::Value,
        body: &ScalarBody,
    ) -> Result<Self, BackendCompileError> {
        let result_offset = body
            .outgoing_scalars
            .checked_mul(SCALAR_BYTES)
            .filter(|&offset| offset <= i32::MAX as usize - SCALAR_BYTES)
            .ok_or_else(|| internal_error("Compact JIT call area exceeds CLIF stack slot range"))?;
        let pointer = module.target_config().pointer_type();
        let function = builder.ins().load(
            pointer,
            MemFlagsData::trusted(),
            vmctx,
            offset_of!(JitVmCtx, call) as i32,
        );
        let mut signature = module.make_signature();
        // Runtime pointer, Compact word PC, staged scalar pointer, result pointer.
        signature.params.extend([AbiParam::new(pointer); 4]);
        signature.returns.push(AbiParam::new(types::I32));
        Ok(Self {
            function,
            signature: builder.import_signature(signature),
            param_count: body.param_count,
            outgoing_scalars: body.outgoing_scalars,
            result_offset: result_offset as i32,
            stack: None,
            banked_result: None,
        })
    }

    fn stack(&mut self, builder: &mut FunctionBuilder<'_>) -> ir::StackSlot {
        *self.stack.get_or_insert_with(|| {
            // Exactly the outgoing bank followed by one reusable result word.
            // An empty bank still provides an aligned non-null pointer for zero arguments.
            let bytes = self.result_offset as u32 + SCALAR_BYTES as u32;
            builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                bytes,
                SCALAR_BYTES.trailing_zeros() as u8,
            ))
        })
    }
}

impl BodyLowering<'_> {
    pub(super) fn stage(&mut self, outgoing: u32, src: u32) -> Result<(), BackendCompileError> {
        let outgoing = outgoing as usize;
        if outgoing >= self.calls.outgoing_scalars {
            return Err(internal_error("unknown Compact JIT outgoing scalar slot"));
        }
        let (ty, value) = self.read(src)?;
        let bits = self.pack_scalar(ty, value);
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
        if self_tail && arg_count != self.calls.param_count {
            return Err(internal_error("invalid Compact JIT self-tail arity"));
        }
        let stack = self.calls.stack(&mut self.builder);
        let args =
            self.builder
                .ins()
                .stack_addr(self.pointer, stack, (arg_base * SCALAR_BYTES) as i32);
        let result_offset = self.calls.result_offset;
        let out = self
            .builder
            .ins()
            .stack_addr(self.pointer, stack, result_offset);
        let status = self.invoke_call(pc, args, out);
        if self_tail {
            self.restart_if_tail(status, args, cancel)?;
        }
        self.check_status(status);
        if let Some(dst) = result {
            self.load_scalar_result(dst, stack, result_offset)?;
        }
        Ok(())
    }

    /// Inline a pure value only if the exact invocation admitted all its
    /// logical frames. A miss stages the original snapshot in a cold block.
    /// The caller has not published a result, even on arithmetic overflow.
    pub(super) fn inline_call(
        &mut self,
        site: &InlineCall,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let args = site
            .args
            .get(..usize::from(site.count))
            .ok_or_else(|| internal_error("invalid Compact JIT inline arity"))?;
        if site.depth == 0 {
            return Err(internal_error("missing Compact JIT inline depth"));
        }
        let fits = |builder: &mut FunctionBuilder<'_>, offset: usize, required: i64| {
            let capacity = builder.ins().load(
                types::I32,
                MemFlagsData::trusted(),
                self.vmctx,
                offset as i32,
            );
            builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, capacity, required)
        };
        let depth = fits(
            &mut self.builder,
            offset_of!(JitVmCtx, inline_depth),
            site.depth.into(),
        );
        let slots = fits(
            &mut self.builder,
            offset_of!(JitVmCtx, inline_slots),
            site.slots.into(),
        );
        let admitted = self.builder.ins().band(depth, slots);
        let fast = self.builder.create_block();
        let miss = self.builder.create_block();
        self.builder.set_cold_block(miss);
        let join = self.builder.create_block();
        self.builder.ins().brif(admitted, fast, &[], miss, &[]);
        self.builder.switch_to_block(fast);
        let (ty, value) = self.inline_value(site, args, miss)?;
        self.write(site.result, ty, value)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(miss);
        // The callback receives only the snapshot pointer. Runtime stages it at
        // the real base from this call's original verified instruction.
        for (index, &src) in args.iter().enumerate() {
            self.stage(index as u32, u32::from(src))?;
        }
        self.call(
            site.pc as usize,
            0,
            args.len(),
            Some(site.result),
            false,
            cancel,
        )?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        Ok(())
    }

    fn inline_value(
        &mut self,
        site: &InlineCall,
        args: &[u16],
        miss: ir::Block,
    ) -> Result<(ValueType, ir::Value), BackendCompileError> {
        let param = |this: &mut Self, index: u16| {
            let slot = args
                .get(usize::from(index))
                .ok_or_else(|| internal_error("unknown inline parameter"))?;
            this.read(u32::from(*slot))
        };
        let (steps, result) = site
            .value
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
        resolve(self, &values, result)
    }

    pub(super) fn call_with_banks(
        &mut self,
        pc: usize,
        result: Option<u32>,
    ) -> Result<(), BackendCompileError> {
        let stack = *self.calls.banked_result.get_or_insert_with(|| {
            self.builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                SCALAR_BYTES as u32,
                SCALAR_BYTES.trailing_zeros() as u8,
            ))
        });
        // Null selects Runtime's staged banks, never the scalar self-tail route.
        let args = self.builder.ins().iconst(self.pointer, 0);
        let out = self.builder.ins().stack_addr(self.pointer, stack, 0);
        let status = self.invoke_call(pc, args, out);
        self.check_status(status);
        if let Some(dst) = result {
            self.load_scalar_result(dst, stack, 0)?;
        }
        Ok(())
    }

    fn invoke_call(&mut self, pc: usize, args: ir::Value, out: ir::Value) -> ir::Value {
        let pc = self.builder.ins().iconst(self.pointer, pc as i64);
        // The callback owns call safepoints and can grow Scratch. Non-null
        // scalar pointers address this native frame, not the ABI ingress window.
        let call = self.builder.ins().call_indirect(
            self.calls.signature,
            self.calls.function,
            &[self.runtime, pc, args, out],
        );
        self.builder.inst_results(call)[0]
    }

    fn restart_if_tail(
        &mut self,
        status: ir::Value,
        args: ir::Value,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let restart = self.builder.create_block();
        let ordinary = self.builder.create_block();
        let tail = self
            .builder
            .ins()
            .icmp_imm_s(IntCC::Equal, status, i64::from(JIT_STATUS_TAIL));
        self.builder.ins().brif(tail, restart, &[], ordinary, &[]);
        self.builder.switch_to_block(restart);
        // Rebind all parameters from the parallel snapshot. Runtime has already
        // polled for this tail call; reenter the body, not the ABI prologue.
        for index in 0..self.calls.param_count {
            check_cancel(cancel)?;
            let (ty, var) = self.slots[index];
            let value = self.parameter(args, index, ty)?;
            self.builder.def_var(var, value);
        }
        let entry = self.block(0)?;
        self.builder.ins().jump(entry, &[]);
        self.builder.switch_to_block(ordinary);
        Ok(())
    }
}
