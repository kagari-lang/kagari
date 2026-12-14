//! Lower verified Compact bodies to the shared native entry ABI.
mod allocation;
mod call;
mod direct;
mod managed;
mod numeric;
mod ranges;
mod region;

use self::{
    call::CallLowering, direct::DirectCalls, managed::AllocationValue, numeric::Exit,
    region::Region,
};
use super::{Target, check_cancel};
use crate::internal_error;
use cranelift_codegen::{
    CodegenResult, Context, RelocTarget,
    control::ControlPlane,
    ir::{self, AbiParam, InstBuilder, MemFlagsData, Opcode, Signature, condcodes::IntCC, types},
    isa::TargetIsa,
    settings::OptLevel,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use cranelift_module::{FuncId, Linkage, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{diagnostic::BackendCompileError, object::ObjectBody};
use kagari_exec::{
    abi::{
        native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
        representation::ValueType,
    },
    jit::{
        JitBody, JitInstruction, JitVmCtx, PollSite, ScalarCondition, ScalarOperand,
        ScalarTerminator, ScalarTrap,
    },
    operations::LoopPredicate,
};
use kagari_types::arithmetic::{IntegerBinaryOp, OverflowPolicy};
use std::{
    collections::BTreeMap,
    mem::{offset_of, size_of},
};

pub(crate) fn define(
    module: &mut impl Module,
    symbol: Option<&str>,
    body: &JitBody,
    cancel: &CancellationToken,
) -> Result<(FuncId, ObjectBody), BackendCompileError> {
    define_linked(module, symbol, body, cancel, None, &[], &[])
}

pub(super) fn signature(module: &impl Module) -> Signature {
    let mut signature = module.make_signature();
    signature
        .params
        .extend([AbiParam::new(module.target_config().pointer_type()); 3]);
    signature.returns.push(AbiParam::new(types::I32));
    signature
}

pub(super) fn define_linked(
    module: &mut impl Module,
    symbol: Option<&str>,
    body: &JitBody,
    cancel: &CancellationToken,
    declared: Option<FuncId>,
    targets: &[Option<Target>],
    bodies: &[Option<JitBody>],
) -> Result<(FuncId, ObjectBody), BackendCompileError> {
    if body.param_count > body.slots.len() {
        return Err(internal_error("Compact JIT parameters exceed slot count"));
    }
    let target = module.target_config();
    let pointer = target.pointer_type();
    let mut context = module.make_context();
    context.func.signature = signature(module);
    let direct_calls = DirectCalls::new(body, targets, module, &mut context.func, cancel)?;
    let mut frontend = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
    let prologue = builder.create_block();
    builder.append_block_params_for_function_params(prologue);
    builder.switch_to_block(prologue);
    let vmctx = builder.block_params(prologue)[0];
    let args = builder.block_params(prologue)[1];
    let out = builder.block_params(prologue)[2];
    let error = builder.create_block();
    builder.append_block_param(error, types::I32);
    builder.set_cold_block(error);
    let runtime = builder.ins().load(
        pointer,
        MemFlagsData::trusted(),
        vmctx,
        offset_of!(JitVmCtx, runtime) as i32,
    );

    let calls = CallLowering::new(&mut builder, module, vmctx, body, cancel)?;

    let mut lower = BodyLowering {
        builder,
        overflow: body.overflow,
        slots: Vec::with_capacity(body.slots.len()),
        blocks: Vec::with_capacity(body.blocks.len()),
        vmctx,
        pointer,
        runtime,
        calls,
        effects: None,
        direct_calls,
        region: None,
        allocations: BTreeMap::new(),
        bodies,
        region_budget: 128,
        out,
        error,
    };
    lower.emit_body(body, args, cancel)?;
    lower.builder.finalize(target);
    let analyzed = ranges::simplify(&mut context.func, cancel)?;
    check_cancel(cancel)?;
    if analyzed && symbol.is_none() {
        optimize_loop(body, &mut context, module.isa())
            .map_err(|e| internal_error(format!("optimize native loop: {e}")))?;
        check_cancel(cancel)?;
    }
    let signature = &context.func.signature;
    let id = if let Some(id) = declared {
        id
    } else {
        match symbol {
            Some(name) => module.declare_function(name, Linkage::Export, signature),
            None => module.declare_anonymous_function(signature),
        }
        .map_err(|e| internal_error(format!("declare Compact native body: {e}")))?
    };
    module
        .define_function(id, &mut context)
        .map_err(|e| internal_error(format!("define Compact native body: {e}")))?;
    let code = context
        .compiled_code()
        .ok_or_else(|| internal_error("compiled Compact native code unavailable"))?;
    // All AOT helper calls go through the context. Do not publish code needing
    // external symbols, including libcalls introduced by machine lowering.
    if symbol.is_some()
        && let Some(reloc) = code
            .buffer
            .relocs()
            .iter()
            .find(|reloc| matches!(reloc.target, RelocTarget::ExternalName(_)))
    {
        let target = reloc.target.display(Some(&context.func.params));
        return Err(internal_error(format!(
            "unexpected Compact AOT relocation: {target}"
        )));
    }
    let layout = code
        .buffer
        .frame_layout()
        .ok_or_else(|| internal_error("compiled Compact native frame layout unavailable"))?;
    // Cranelift 0.137's SP-to-FP offset includes spills, callee-save storage,
    // explicit stack slots, and the outgoing ABI argument area. With no machine
    // tail calls or stack arguments, 128 more bytes cover x86-64/Arm64 linkage,
    // incoming Win64 home space, alignment, and inline probe reach. Runtime
    // budgets the Rust helper's own frame(s) separately.
    const ABI_OVERHEAD: u32 = 128;
    let stack_bytes = layout
        .frame_to_fp_offset
        .checked_add(ABI_OVERHEAD)
        .ok_or_else(|| internal_error("Compact native stack bound overflow"))?;
    let code_bytes = code.code_info().total_size;
    // Cranelift JIT can redirect a distant call to a 16-byte veneer
    // following this body. Bound its reach before finalizing relocations.
    if symbol.is_none() && !targets.is_empty() {
        let reach = if cfg!(target_arch = "aarch64") {
            1u64 << 27
        } else {
            1u64 << 31
        };
        let reserved = (code.buffer.relocs().len() as u64) * 16;
        if reserved != 0 && u64::from(code_bytes) + reserved >= reach {
            return Err(internal_error("Compact call veneer out of range"));
        }
    }
    Ok((
        id,
        ObjectBody {
            stack_bytes,
            code_bytes,
        },
    ))
}

// Only run the extra pass on bounded loops with repeated opportunities
// for address and tag reuse. Count unsigned tests even after proving their
// branches, since their address computations can still be redundant.
fn optimize_loop(body: &JitBody, context: &mut Context, isa: &dyn TargetIsa) -> CodegenResult<()> {
    if isa.flags().opt_level() != OptLevel::None
        || !body.blocks.iter().any(|b| {
            matches!(
                b.terminator,
                ScalarTerminator::Jump { poll: Some(_), .. } | ScalarTerminator::ForLoop { .. }
            )
        })
    {
        return Ok(());
    }
    let func = &context.func;
    let mut guards = 0;
    for block in &func.layout {
        for inst in func.layout.block_insts(block) {
            let data = &func.dfg.insts[inst];
            match data.opcode() {
                // Reciprocal expansion regresses hot remainders. Calls to
                // other bodies make reuse less likely across the loop.
                Opcode::Urem | Opcode::Srem | Opcode::Udiv | Opcode::Sdiv | Opcode::Call => {
                    return Ok(());
                }
                Opcode::Icmp if data.cond_code() == Some(IntCC::UnsignedLessThan) => guards += 1,
                _ => {}
            }
        }
    }
    if guards < 2 {
        return Ok(());
    }
    // Follow Cranelift 0.137's e-graph preconditions. JITModule still
    // owns code emission and all relocations.
    context.flowgraph();
    context.eliminate_unreachable_code(isa)?;
    context.remove_constant_phis(isa)?;
    context.func.dfg.resolve_all_aliases();
    context.egraph_pass(isa, &mut ControlPlane::default())
}

struct BodyLowering<'a> {
    builder: FunctionBuilder<'a>,
    overflow: OverflowPolicy,
    slots: Vec<(ValueType, Variable)>,
    blocks: Vec<ir::Block>,
    vmctx: ir::Value,
    pointer: ir::Type,
    runtime: ir::Value,
    calls: CallLowering,
    effects: Option<ir::SigRef>,
    direct_calls: DirectCalls,
    region: Option<Region>,
    allocations: BTreeMap<u32, AllocationValue>,
    bodies: &'a [Option<JitBody>],
    region_budget: usize,
    out: ir::Value,
    error: ir::Block,
}

impl BodyLowering<'_> {
    fn emit_body(
        &mut self,
        body: &JitBody,
        args: ir::Value,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        for (index, &ty) in body.slots.iter().enumerate() {
            check_cancel(cancel)?;
            let var = self.builder.declare_var(scalar_type(ty)?);
            self.slots.push((ty, var));
            if index < body.param_count {
                let value = self.parameter(args, index, ty)?;
                self.builder.def_var(var, value);
            }
        }
        for _ in &body.blocks {
            check_cancel(cancel)?;
            self.blocks.push(self.builder.create_block());
        }
        // The ABI arguments may point into Scratch, which helpers can grow.
        // Back edges and self-tail restarts bypass these ingress loads.
        let entry = self.block(0)?;
        self.builder.ins().jump(entry, &[]);
        for (index, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            self.builder.switch_to_block(self.blocks[index]);
            for instruction in &block.instructions {
                check_cancel(cancel)?;
                self.instruction(instruction, cancel)?;
            }
            self.terminator(&block.terminator, cancel)?;
        }
        self.builder.switch_to_block(self.error);
        let status = self.builder.block_params(self.error)[0];
        self.builder.ins().return_(&[status]);
        // Later blocks and generated switch/loop edges can add predecessors.
        self.builder.seal_all_blocks();
        Ok(())
    }

    fn parameter(
        &mut self,
        args: ir::Value,
        index: usize,
        ty: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        if ty == ValueType::Unit {
            return Ok(self.builder.ins().iconst(types::I8, 0));
        }
        let offset = index
            .checked_mul(size_of::<u64>())
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| internal_error("Compact JIT argument offset exceeds CLIF range"))?;
        let bits = self
            .builder
            .ins()
            .load(types::I64, MemFlagsData::trusted(), args, offset);
        self.unpack_scalar(ty, bits)
    }

    fn instruction(
        &mut self,
        instruction: &JitInstruction,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match *instruction {
            JitInstruction::Constant { dst, bits } => {
                let (ty, _) = self.slot(dst)?;
                if (ty == ValueType::Unit && bits != 0) || (ty == ValueType::Bool && bits > 1) {
                    return Err(internal_error("invalid Compact JIT scalar constant"));
                }
                let bits = self.builder.ins().iconst(types::I64, bits as i64);
                let value = self.unpack_scalar(ty, bits)?;
                self.write(dst, ty, value)?;
            }
            JitInstruction::Copy { dst, src } => {
                let (ty, value) = self.read(src)?;
                self.write(dst, ty, value)?;
            }
            JitInstruction::Hash { dst, src, kind } => {
                let tag = self.builder.ins().iconst(types::I64, kind as i64);
                let bits = self.read_bits(src)?;
                let hash =
                    self.scalar_leaf(types::I64, offset_of!(JitVmCtx, hash_scalar), tag, bits);
                self.write(dst, ValueType::I64, hash)?;
            }
            JitInstruction::Numeric {
                pc,
                op,
                dst,
                lhs,
                rhs,
            } => {
                let lhs = self.operand(lhs)?;
                let rhs = rhs.map(|operand| self.operand(operand)).transpose()?;
                let (ty, value) = self.numeric(
                    self.region
                        .as_ref()
                        .map_or(Exit::Trap(pc), |r| Exit::Miss(r.miss)),
                    op,
                    lhs,
                    rhs,
                )?;
                self.write(dst, ty, value)?;
            }
            JitInstruction::Array {
                pc,
                receiver,
                index,
                kind,
                transfer,
            } => self.array(pc, receiver, index, kind, transfer)?,
            JitInstruction::Equal {
                pc,
                dst,
                left,
                right,
                text,
                invert,
            } => self.equal(pc, dst, [left, right], text, invert)?,
            JitInstruction::Literal { dst, index, .. } => self.literal(dst, index)?,
            JitInstruction::Enum { pc, dst, operation } => self.enumeration(pc, dst, operation)?,
            JitInstruction::Field {
                pc,
                receiver,
                layout,
                transfer,
            } => self.field(pc, receiver, layout, transfer)?,
            JitInstruction::CopyRoot { dst, src } => self.copy_root(dst, src)?,
            JitInstruction::StageBank { dst, src } => self.stage_bank(dst, src)?,
            JitInstruction::Stage { outgoing, src } => self.stage(outgoing, src)?,
            JitInstruction::Call {
                pc,
                arg_base,
                arg_count,
                result,
                self_tail,
            } => self.call(pc, arg_base, arg_count, result, self_tail, cancel)?,
            JitInstruction::Dispatch(ref group) => self.dispatch(group, cancel)?,
            JitInstruction::Direct(ref site) => self.direct(site, cancel)?,
            JitInstruction::Inline(ref site) => self.inline_call(site, cancel)?,
            JitInstruction::Allocate(ref plan) => self.allocate(plan)?,
            JitInstruction::BindAllocation { root, length } => {
                self.bind_allocation(root, length)?
            }
            JitInstruction::Primitive {
                pc,
                kind,
                receiver,
                scalar_base,
                first_out,
                clear,
            } => {
                self.primitive(pc, kind, [receiver, scalar_base], first_out, clear)?;
            }
            JitInstruction::CallWithBanks { pc, scalar_result } => {
                self.call_with_banks(pc, scalar_result)?;
            }
            JitInstruction::Effect { pc, inputs, output } => self.effect(pc, inputs, output)?,
        }
        Ok(())
    }

    fn terminator(
        &mut self,
        terminator: &ScalarTerminator,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match *terminator {
            ScalarTerminator::Jump { target, poll } => {
                let target = self.block(target)?;
                if EXECUTION_CANCELLATION && let Some(pc) = poll {
                    self.poll(PollSite::Instruction(pc));
                }
                self.builder.ins().jump(target, &[]);
            }
            ScalarTerminator::Branch { condition, yes, no } => {
                let (yes, no) = (self.block(yes)?, self.block(no)?);
                let condition = self.condition(condition)?;
                self.builder.ins().brif(condition, yes, &[], no, &[]);
            }
            ScalarTerminator::Switch {
                slot,
                ref cases,
                default,
            } => self.switch(slot, cases, default, cancel)?,
            ScalarTerminator::ForLoop {
                predicate,
                pc,
                index,
                limit,
                step,
                back,
                exit,
            } => {
                let (back, exit) = (self.block(back)?, self.block(exit)?);
                self.for_loop(pc, index, limit, step, predicate, [back, exit])?;
            }
            ScalarTerminator::Return { pc, value } => self.return_value(pc, value)?,
            ScalarTerminator::ReturnRef { pc } => {
                // The result remains in Runtime's root bank until return admission.
                self.return_ok(pc);
            }
            ScalarTerminator::Trap { pc } => {
                let status = self.trap_status(ScalarTrap::Trap, pc)?;
                self.builder.ins().jump(self.error, &[status.into()]);
            }
        }
        Ok(())
    }

    fn condition(&mut self, condition: ScalarCondition) -> Result<ir::Value, BackendCompileError> {
        match condition {
            ScalarCondition::Truthy(slot) => {
                let (ty, value) = self.read(slot)?;
                if ty != ValueType::Bool {
                    return Err(internal_error("Compact JIT truth test requires Bool"));
                }
                Ok(value)
            }
            ScalarCondition::EqualI32 { lhs, rhs } => {
                let lhs = self.read_as(lhs, ValueType::I32)?;
                let rhs = self.read_as(rhs, ValueType::I32)?;
                Ok(self.builder.ins().icmp(IntCC::Equal, lhs, rhs))
            }
            ScalarCondition::LessI32 { lhs, rhs } => {
                let lhs = self.read_as(lhs, ValueType::I32)?;
                let rhs = match rhs {
                    ScalarOperand::Slot(slot) => self.read_as(slot, ValueType::I32)?,
                    ScalarOperand::Immediate(value) => {
                        self.builder.ins().iconst(types::I32, i64::from(value))
                    }
                };
                Ok(self.builder.ins().icmp(IntCC::SignedLessThan, lhs, rhs))
            }
        }
    }

    fn switch(
        &mut self,
        slot: u32,
        cases: &[(u64, usize)],
        default: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let default = self.block(default)?;
        let (ty, value) = self.read(slot)?;
        // Case keys are Compact carrier bits, including sign-extended integers.
        let bits = self.pack_scalar(ty, value);
        let mut switch = Switch::new();
        for &(key, target) in cases {
            check_cancel(cancel)?;
            let key = u128::from(key);
            if switch.entries().contains_key(&key) {
                return Err(internal_error("duplicate Compact JIT switch key"));
            }
            switch.set_entry(key, self.block(target)?);
        }
        switch.emit(&mut self.builder, bits, default);
        Ok(())
    }

    fn for_loop(
        &mut self,
        pc: usize,
        index: u32,
        limit: u32,
        step: i32,
        predicate: LoopPredicate,
        [back, exit]: [ir::Block; 2],
    ) -> Result<(), BackendCompileError> {
        let (ty, value) = self.read(index)?;
        if !matches!(ty, ValueType::I32 | ValueType::I64) {
            return Err(internal_error("Compact JIT loop index requires I32 or I64"));
        }
        let step = self.builder.ins().iconst(scalar_type(ty)?, i64::from(step));
        let next = self.arithmetic(Exit::Trap(pc), IntegerBinaryOp::Add, true, value, step)?;
        self.write(index, ty, next)?;
        // The comparison sees the updated index even when the limit aliases it.
        let limit = self.read_as(limit, ty)?;
        let condition = match predicate {
            LoopPredicate::Less => IntCC::SignedLessThan,
            LoopPredicate::NotEqual => IntCC::NotEqual,
        };
        let again = self.builder.ins().icmp(condition, next, limit);
        if EXECUTION_CANCELLATION {
            let taken = self.builder.create_block();
            self.builder.ins().brif(again, taken, &[], exit, &[]);
            self.builder.switch_to_block(taken);
            self.poll(PollSite::ForLoopBackEdge(pc));
            self.builder.ins().jump(back, &[]);
        } else {
            self.builder.ins().brif(again, back, &[], exit, &[]);
        }
        Ok(())
    }

    fn trap_status(
        &mut self,
        trap: ScalarTrap,
        pc: usize,
    ) -> Result<ir::Value, BackendCompileError> {
        let status = trap
            .status(pc)
            .ok_or_else(|| internal_error("Compact word PC exceeds native status range"))?;
        Ok(self.builder.ins().iconst(types::I32, i64::from(status)))
    }

    fn trap_if(
        &mut self,
        trap: ScalarTrap,
        exit: Exit,
        condition: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let failed = match exit {
            Exit::Trap(_) => self.builder.create_block(),
            Exit::Miss(miss) => miss,
        };
        let next = self.builder.create_block();
        self.builder.ins().brif(condition, failed, &[], next, &[]);
        if let Exit::Trap(pc) = exit {
            // Materialize the status and word PC only on a taken failure.
            self.builder.set_cold_block(failed);
            self.builder.switch_to_block(failed);
            let status = self.trap_status(trap, pc)?;
            self.builder.ins().jump(self.error, &[status.into()]);
        }
        self.builder.switch_to_block(next);
        Ok(())
    }

    fn poll(&mut self, site: PollSite) {
        let mut signature = Signature::new(self.builder.func.signature.call_conv);
        signature.params.extend([AbiParam::new(self.pointer); 2]);
        signature.returns.push(AbiParam::new(types::I32));
        let signature = self.builder.import_signature(signature);
        let callback = self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted(),
            self.vmctx,
            offset_of!(JitVmCtx, poll) as i32,
        );
        let site = self
            .builder
            .ins()
            .iconst(self.pointer, site.encode() as i64);
        let call = self
            .builder
            .ins()
            .call_indirect(signature, callback, &[self.runtime, site]);
        let status = self.builder.inst_results(call)[0];
        self.check_status(status);
    }

    fn check_status(&mut self, status: ir::Value) {
        let failed =
            self.builder
                .ins()
                .icmp_imm_s(IntCC::NotEqual, status, i64::from(JIT_STATUS_OK));
        self.stop_if(failed, status);
    }

    fn stop_if(&mut self, condition: ir::Value, status: ir::Value) {
        let next = self.builder.create_block();
        self.builder
            .ins()
            .brif(condition, self.error, &[status.into()], next, &[]);
        self.builder.switch_to_block(next);
    }

    fn return_value(&mut self, pc: usize, value: Option<u32>) -> Result<(), BackendCompileError> {
        if let Some(slot) = value {
            let (ty, value) = self.read(slot)?;
            let bits = self.pack_scalar(ty, value);
            self.builder
                .ins()
                .store(MemFlagsData::trusted(), bits, self.out, 0);
        }
        self.return_ok(pc);
        Ok(())
    }

    fn return_ok(&mut self, pc: usize) {
        let pc = self.builder.ins().iconst(self.pointer, pc as i64);
        self.builder.ins().store(
            MemFlagsData::trusted(),
            pc,
            self.vmctx,
            offset_of!(JitVmCtx, return_pc) as i32,
        );
        let ok = self
            .builder
            .ins()
            .iconst(types::I32, i64::from(JIT_STATUS_OK));
        self.builder.ins().return_(&[ok]);
    }

    fn load_scalar_result(
        &mut self,
        dst: u32,
        stack: ir::StackSlot,
        offset: i32,
    ) -> Result<(), BackendCompileError> {
        let (ty, _) = self.slot(dst)?;
        let bits = self
            .builder
            .ins()
            .stack_load(self.pointer, types::I64, stack, offset);
        let value = self.unpack_scalar(ty, bits)?;
        self.write(dst, ty, value)
    }

    fn block(&self, index: usize) -> Result<ir::Block, BackendCompileError> {
        self.blocks
            .get(index)
            .copied()
            .ok_or_else(|| internal_error("unknown Compact JIT block target"))
    }

    fn slot(&self, index: u32) -> Result<(ValueType, Variable), BackendCompileError> {
        self.slots
            .get(index as usize)
            .copied()
            .ok_or_else(|| internal_error("unknown Compact JIT scalar slot"))
    }

    fn read(&mut self, index: u32) -> Result<(ValueType, ir::Value), BackendCompileError> {
        // Definite initialization on reachable paths is proved by Compact verification.
        let (ty, var) = self.slot(index)?;
        Ok((ty, self.builder.use_var(var)))
    }

    fn read_as(
        &mut self,
        index: u32,
        expected: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        let (ty, value) = self.read(index)?;
        if ty != expected {
            return Err(internal_error("mismatched Compact JIT operand slot type"));
        }
        Ok(value)
    }

    fn write(
        &mut self,
        index: u32,
        ty: ValueType,
        value: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let (slot_ty, var) = self.slot(index)?;
        if slot_ty != ty {
            return Err(internal_error(
                "mismatched Compact JIT destination slot type",
            ));
        }
        self.builder
            .try_def_var(var, value)
            .map_err(|_| internal_error("mismatched CLIF type for Compact JIT destination"))
    }

    fn unpack_scalar(
        &mut self,
        ty: ValueType,
        bits: ir::Value,
    ) -> Result<ir::Value, BackendCompileError> {
        Ok(match scalar_type(ty)? {
            types::I64 => bits,
            types::F32 => {
                let bits = self.builder.ins().ireduce(types::I32, bits);
                self.builder
                    .ins()
                    .bitcast(types::F32, MemFlagsData::new(), bits)
            }
            types::F64 => self
                .builder
                .ins()
                .bitcast(types::F64, MemFlagsData::new(), bits),
            ty => self.builder.ins().ireduce(ty, bits),
        })
    }

    fn pack_scalar(&mut self, ty: ValueType, value: ir::Value) -> ir::Value {
        match ty {
            ValueType::I64 | ValueType::U64 => value,
            ValueType::I32 => self.builder.ins().sextend(types::I64, value),
            ValueType::F64 => self
                .builder
                .ins()
                .bitcast(types::I64, MemFlagsData::new(), value),
            ValueType::F32 => {
                let bits = self
                    .builder
                    .ins()
                    .bitcast(types::I32, MemFlagsData::new(), value);
                self.builder.ins().uextend(types::I64, bits)
            }
            ValueType::Unit | ValueType::Bool | ValueType::Char => {
                self.builder.ins().uextend(types::I64, value)
            }
            _ => unreachable!("only scalar slot types are declared"),
        }
    }
}

fn scalar_type(ty: ValueType) -> Result<ir::Type, BackendCompileError> {
    // Narrow numeric domains keep their Compact slot types; numeric lowering
    // checks and computes at the operation's semantic width.
    match ty {
        ValueType::Unit | ValueType::Bool => Ok(types::I8),
        ValueType::I32 | ValueType::Char => Ok(types::I32),
        ValueType::I64 | ValueType::U64 => Ok(types::I64),
        ValueType::F32 => Ok(types::F32),
        ValueType::F64 => Ok(types::F64),
        _ => Err(BackendCompileError::unsupported(format!(
            "unsupported Compact JIT slot: {ty:?}"
        ))),
    }
}
