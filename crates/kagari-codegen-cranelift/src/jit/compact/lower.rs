//! Lower verified Compact bodies to the shared native entry ABI.
mod allocation;
mod call;
mod direct;
mod managed;
mod numeric;
mod operands;
mod ranges;
mod recursion;
mod region;
mod roots;

use self::{
    call::CallLowering, direct::DirectCalls, numeric::Exit, recursion::Kernel, region::Region,
};
use super::{
    abi, banks, check_cancel,
    column::Tables,
    plan::{self, Expansion, InlineLoop, Inputs, Plan},
};
use crate::internal_error;
use cranelift_codegen::{
    CodegenResult, Context,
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
        CallArgs, JitBody, JitInstruction, JitSlot, JitVmCtx, PollSite, ScalarArguments,
        ScalarCondition, ScalarOperand, ScalarTerminator, ScalarTrap,
    },
    operations::LoopPredicate,
};
use kagari_types::arithmetic::{IntegerBinaryOp, OverflowPolicy};
use std::{
    collections::BTreeMap,
    mem::{offset_of, size_of},
    ops::Range,
};

pub(crate) fn define(
    module: &mut impl Module,
    symbol: Option<&str>,
    body: &JitBody,
    cancel: &CancellationToken,
) -> Result<(FuncId, ObjectBody), BackendCompileError> {
    let plan = Plan::new(Plan::direct_heap(module));
    define_linked(module, symbol, body, cancel, plan, &[], &Tables::default())
}

pub(super) fn define_linked(
    module: &mut impl Module,
    symbol: Option<&str>,
    body: &JitBody,
    cancel: &CancellationToken,
    plan: Plan,
    bodies: &[Option<JitBody>],
    tables: &Tables,
) -> Result<(FuncId, ObjectBody), BackendCompileError> {
    if body.param_count > body.slots.len() {
        return Err(internal_error("Compact JIT parameters exceed slot count"));
    }
    let expansion = plan.expansion;
    let declared = plan.core;
    let target = module.target_config();
    let pointer = target.pointer_type();
    let mut context = module.make_context();
    context.func.signature = match declared {
        Some(core) => module
            .declarations()
            .get_function_decl(core.id)
            .signature
            .clone(),
        None => abi::signature(module),
    };
    let kernel = Kernel::prepare(module, &mut context.func, body, &plan, cancel)?;
    let direct_calls = DirectCalls::new(&plan, module, &mut context.func, cancel)?;
    let mut frontend = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
    let prologue = builder.create_block();
    builder.append_block_params_for_function_params(prologue);
    builder.switch_to_block(prologue);
    let vmctx = builder.block_params(prologue)[0];
    let (ingress, out, credit) = if let Some(core) = declared {
        let args = if core.words.is_some() {
            Ingress::Scalars(prologue)
        } else {
            Ingress::Bank(builder.block_params(prologue)[2])
        };
        (args, None, builder.block_params(prologue)[1])
    } else {
        let params = builder.block_params(prologue);
        (
            Ingress::Bank(params[1]),
            Some(params[2]),
            abi::credit(&mut builder, vmctx),
        )
    };
    let error = builder.create_block();
    builder.append_block_param(error, types::I32);
    builder.set_cold_block(error);
    let runtime = builder.ins().load(
        pointer,
        MemFlagsData::trusted(),
        vmctx,
        offset_of!(JitVmCtx, runtime) as i32,
    );

    let calls = CallLowering::new(&mut builder, pointer, credit, body, cancel)?;

    let root_base = builder.declare_var(pointer);
    let mut lower = BodyLowering {
        direct_heap: plan.direct_heap,
        cancel,
        scalar_end: body.slots.len() + body.outgoing_scalars,
        outgoing_words: BTreeMap::new(),
        root_base,
        root_vars: BTreeMap::new(),
        outgoing_refs: banks::root_window(body, pointer)?,
        private_outgoing: declared.is_some() && !EXECUTION_CANCELLATION && body.outgoing_refs != 0,
        staged_end: 0,
        builder,
        overflow: body.overflow,
        slots: Vec::with_capacity(body.slots.len()),
        blocks: Vec::with_capacity(body.blocks.len()),
        vmctx,
        pointer,
        runtime,
        calls,
        arguments: body.arguments.as_deref(),
        effects: None,
        direct_calls,
        copies: &[],
        region: None,
        array_lengths: BTreeMap::new(),
        bodies,
        tables: (module, tables),

        out,
        error,
    };
    lower.emit_body(body, ingress, kernel.as_ref(), &plan, cancel)?;
    lower.builder.finalize(target);
    ranges::simplify(&mut context.func, cancel)?;
    check_cancel(cancel)?;
    if symbol.is_none() {
        optimize_managed(body, expansion, &mut context, module.isa())
            .map_err(|e| internal_error(format!("optimize managed operations: {e}")))?;
        check_cancel(cancel)?;
    }
    let signature = &context.func.signature;
    let id = if let Some(core) = declared {
        core.id
    } else {
        match symbol {
            Some(name) => module.declare_function(name, Linkage::Export, signature),
            None => module.declare_anonymous_function(signature),
        }
        .map_err(|e| internal_error(format!("declare Compact native body: {e}")))?
    };
    let mut bounds = abi::emit(module, context, id, symbol.is_some())?;
    if let Some(kernel) = kernel {
        kernel.include(&mut bounds)?;
    }
    if let Some(core) = declared {
        check_cancel(cancel)?;
        abi::adapter(module, body, core, bounds)
    } else {
        Ok((id, bounds))
    }
}

// A substituted region can introduce loops and repeated guards even
// when the original caller has no back edge or also calls other bodies.
fn optimize_managed(
    body: &JitBody,
    expansion: Expansion,
    context: &mut Context,
    isa: &dyn TargetIsa,
) -> CodegenResult<()> {
    let expanded = expansion != Expansion::None;
    let has_loop = expansion == Expansion::Loop || abi::has_loop(body);
    if isa.flags().opt_level() != OptLevel::None || !(expanded || has_loop) {
        return Ok(());
    }
    let func = &context.func;
    let mut guards = 0;
    let mut word_test = false;
    for block in &func.layout {
        for inst in func.layout.block_insts(block) {
            let data = &func.dfg.insts[inst];
            match data.opcode() {
                // Do not introduce reciprocal expansion on hot remainders.
                Opcode::Urem | Opcode::Srem | Opcode::Udiv | Opcode::Sdiv => return Ok(()),
                Opcode::Call if !expanded => return Ok(()),
                Opcode::Brif => {
                    let condition = func.dfg.inst_args(inst)[0];
                    word_test |= matches!(func.dfg.value_type(condition), types::I32 | types::I64);
                }
                Opcode::Icmp if data.cond_code() == Some(IntCC::UnsignedLessThan) => guards += 1,
                _ => {}
            }
        }
    }
    // Loops can also repeat expanded capacity tests or reuse arithmetic
    // across word-sized sign guards, e.g. both uses of i + 1 in a sum.
    if guards < 2 && !((expanded || word_test) && has_loop) {
        return Ok(());
    }
    optimize_graph(context, isa)
}

fn optimize_graph(context: &mut Context, isa: &dyn TargetIsa) -> CodegenResult<()> {
    // Follow Cranelift 0.137's e-graph preconditions. JITModule still
    // owns code emission and all relocations.
    context.flowgraph();
    context.eliminate_unreachable_code(isa)?;
    context.remove_constant_phis(isa)?;
    context.func.dfg.resolve_all_aliases();
    ranges::order_exits(context);
    context.egraph_pass(isa, &mut ControlPlane::default())?;
    ranges::fold_proven_edges(context);
    Ok(())
}

#[derive(Clone, Copy)]
enum Ingress {
    Bank(ir::Value),
    Scalars(ir::Block),
}

struct BodyLowering<'a> {
    direct_heap: bool,
    cancel: &'a CancellationToken,
    scalar_end: usize,
    outgoing_words: BTreeMap<u32, Variable>,
    builder: FunctionBuilder<'a>,
    overflow: OverflowPolicy,
    slots: Vec<(ValueType, Variable)>,
    root_base: Variable,
    root_vars: BTreeMap<u32, Variable>,
    outgoing_refs: Range<u32>,
    private_outgoing: bool,
    staged_end: u32,
    blocks: Vec<ir::Block>,
    vmctx: ir::Value,
    pointer: ir::Type,
    runtime: ir::Value,
    calls: CallLowering,
    arguments: Option<&'a ScalarArguments>,
    effects: Option<ir::SigRef>,
    direct_calls: DirectCalls<'a>,
    copies: &'a [u32],
    region: Option<Region<'a>>,
    array_lengths: BTreeMap<u32, Variable>,
    bodies: &'a [Option<JitBody>],
    tables: (&'a dyn Module, &'a Tables),
    out: Option<ir::Value>,
    error: ir::Block,
}

// Both C entries and private bodies use the module's platform convention.
// Keep callback parameters explicit so the CLIF verifier checks each call.
fn import_callback<const N: usize>(
    builder: &mut FunctionBuilder<'_>,
    params: [ir::Type; N],
    result: ir::Type,
) -> ir::SigRef {
    let mut sig = Signature::new(builder.func.signature.call_conv);
    sig.params.extend(params.map(AbiParam::new));
    sig.returns.push(AbiParam::new(result));
    builder.import_signature(sig)
}

impl<'a> BodyLowering<'a> {
    fn emit_body(
        &mut self,
        body: &JitBody,
        ingress: Ingress,
        kernel: Option<&Kernel>,
        plan: &'a Plan,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        plan.mirror_roots(body, |slot| {
            self.root_vars
                .insert(slot, self.builder.declare_var(self.pointer));
        });
        self.refresh_roots()?;
        for (index, &ty) in body.slots.iter().enumerate() {
            check_cancel(cancel)?;
            let var = self.builder.declare_var(scalar_type(ty)?);
            self.slots.push((ty, var));
            if index < body.param_count {
                let value = self.parameter(ingress, index, ty)?;
                self.builder.def_var(var, value);
            }
        }
        if let Some(kernel) = kernel {
            self.enter_tree(kernel)?;
        }
        for _ in &body.blocks {
            check_cancel(cancel)?;
            self.blocks.push(self.builder.create_block());
        }
        // The ABI arguments may point into Scratch, which helpers can grow.
        // Back edges and self-tail restarts bypass these ingress loads.
        let entry = self.block(0)?;
        self.builder.ins().jump(entry, &[]);
        let mut recovery_budget = plan::REGION_BUDGET;
        for (index, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            self.copies = plan.delayed_copies(index);
            self.builder.switch_to_block(self.blocks[index]);
            self.staged_end = self.staged_limit(block.staged_entry)?;
            let outgoing = self.successor_limit(body, &block.terminator, cancel)?;
            if self.direct_heap
                && block.staged_entry == 0
                && outgoing == self.outgoing_refs.start
                && let Some(path) = InlineLoop::select(body, index, &mut recovery_budget)
            {
                self.inline_loop(body, index, path, cancel)?;
                continue;
            }
            self.instructions(&block.instructions, body.local_refs, cancel)?;
            self.initialize_to(outgoing)?;
            self.calls
                .transfer(&mut self.builder, self.arguments, index, cancel)?;
            self.terminator(&block.terminator, cancel)?;
        }
        self.builder.switch_to_block(self.error);
        let status = self.builder.block_params(self.error)[0];
        if self.out.is_some() {
            self.builder.ins().return_(&[status]);
        } else {
            let empty = self.builder.ins().iconst(types::I64, 0);
            let word = self.builder.ins().uextend(types::I64, status);
            let failure = self.builder.ins().ishl_imm_u(word, 32);
            self.builder.ins().return_(&[empty, failure]);
        }
        // Later blocks and generated switch/loop edges can add predecessors.
        self.builder.seal_all_blocks();
        Ok(())
    }

    fn parameter(
        &mut self,
        ingress: Ingress,
        index: usize,
        ty: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        if ty == ValueType::Unit {
            return Ok(self.builder.ins().iconst(types::I8, 0));
        }
        let bits = match ingress {
            Ingress::Scalars(block) => self.builder.block_params(block)[index + 2],
            Ingress::Bank(args) => {
                let offset = index
                    .checked_mul(size_of::<u64>())
                    .and_then(|n| i32::try_from(n).ok())
                    .ok_or_else(|| {
                        internal_error("Compact JIT argument offset exceeds CLIF range")
                    })?;
                self.builder
                    .ins()
                    .load(types::I64, MemFlagsData::trusted(), args, offset)
            }
        };
        self.unpack_scalar(ty, bits)
    }

    fn instructions(
        &mut self,
        ops: &[JitInstruction],
        locals: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        for (instruction, inputs) in plan::instructions(ops, locals, self.direct_heap) {
            check_cancel(cancel)?;
            self.instruction(instruction, &inputs, cancel)?;
            self.consumed(instruction);
        }
        Ok(())
    }

    fn instruction(
        &mut self,
        instruction: &JitInstruction,
        inputs: &Inputs,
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
                let (ty, value) = self.numeric(self.numeric_exit(pc), op, lhs, rhs)?;
                self.write(dst, ty, value)?;
            }
            JitInstruction::Array {
                pc,
                bounds,
                receiver,
                index,
                kind,
                transfer,
            } => self.array(pc, receiver, index, kind, transfer, bounds)?,
            JitInstruction::Equal {
                pc,
                dst,
                left,
                right,
                text,
                invert,
            } => self.equal(pc, dst, [left, right], text, invert)?,
            JitInstruction::Literal { pc, dst, index, .. } => self.literal(pc, dst, index)?,
            JitInstruction::StaticRoot { pc, slot, dst } => self.static_root(pc, slot, dst)?,
            JitInstruction::Enum { pc, dst, operation } => {
                self.enumeration(pc, dst, operation, inputs)?
            }
            JitInstruction::Field {
                pc,
                receiver,
                layout,
                transfer,
            } => self.field(pc, receiver, layout, transfer)?,
            JitInstruction::CopyRoot { dst, src } => self.copy_root(dst, src)?,
            JitInstruction::StageBank { dst, src } => self.stage_bank(dst, src)?,
            JitInstruction::Stage { value, src, .. } => self.capture_argument(value, src)?,
            JitInstruction::Call(site) => {
                self.prepare_outgoing()?;
                match site.args {
                    CallArgs::Snapshot {
                        inputs,
                        count,
                        self_tail,
                    } => {
                        self.call(
                            site.pc,
                            inputs,
                            count as usize,
                            site.scalar_result(),
                            self_tail,
                            cancel,
                        )?;
                    }
                    CallArgs::Banks { bases, counts } => {
                        self.consumer_inputs(bases[1].into(), counts[1])?;
                        self.call_with_banks(site.pc, site.scalar_result())?
                    }
                }
            }
            JitInstruction::Dispatch(ref group) => self.dispatch(group, cancel)?,
            JitInstruction::Direct(ref site) => self.direct(site, cancel)?,
            JitInstruction::Inline(ref site) => self.inline_call(site, cancel)?,
            JitInstruction::Allocate(ref plan) => self.allocate(plan, inputs)?,
            JitInstruction::BindArrayLength { root, length } => {
                self.bind_array_length(root, length)?
            }
            JitInstruction::Primitive {
                pc,
                kind,
                bases,
                counts,
            } => self.primitive(pc, kind, bases.map(u32::from), counts[1], inputs)?,
            JitInstruction::Construct { pc, scalars, .. } => {
                self.prepare_outgoing()?;
                self.consumer_inputs(scalars.base.into(), scalars.count)?;
                self.effect(pc, [None, None], None)?;
            }
            JitInstruction::Effect { pc, inputs, output } => {
                self.prepare_outgoing()?;
                self.effect(pc, inputs, output)?;
            }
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
            ScalarTerminator::Select(ref select) => {
                let key = self.read_as(select.slot, ValueType::I32)?;
                let default = self.block(select.default)?;
                let (module, tables) = self.tables;
                let value = tables.read(module, &mut self.builder, select, key, default, cancel)?;
                for slot in select.dst {
                    self.write(slot, ValueType::I32, value)?;
                }
                let join = self.block(select.target)?;
                self.builder.ins().jump(join, &[]);
            }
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
        // A verified signed i8/i16/i32 key has the same low word as its
        // I32 register. Keep that width through Cranelift's switch builder.
        let narrow = ty == ValueType::I32;
        let bits = if narrow {
            value
        } else {
            self.pack_scalar(ty, value)
        };
        let mut switch = Switch::new();
        for &(key, target) in cases {
            check_cancel(cancel)?;
            let key = if narrow {
                let signed = i32::try_from(key as i64)
                    .map_err(|_| internal_error("invalid Compact JIT signed switch key"))?;
                u128::from(signed as u32)
            } else {
                u128::from(key)
            };
            if switch.entries().contains_key(&key) {
                return Err(internal_error("duplicate Compact JIT switch key"));
            }
            switch.set_entry(key, self.block(target)?);
        }
        switch.emit(&mut self.builder, bits, default);
        Ok(())
    }

    // A private expansion can only recover at its original caller.
    fn numeric_exit(&self, pc: usize) -> Exit {
        self.region
            .as_ref()
            .map_or(Exit::Trap(pc), |r| Exit::Miss(r.miss))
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
        let next = self.arithmetic(
            self.numeric_exit(pc),
            IntegerBinaryOp::Add,
            true,
            value,
            step,
        )?;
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
        // A scalar trap publishes the youngest frame during finish.
        self.prepare_outgoing()?;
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

    // Only pointer-sized fields in JitVmCtx and the JitBanks prefix.
    // Reload at the point of use. Stateful calls can relocate the banks.
    fn header_word(&mut self, base: ir::Value, offset: usize) -> ir::Value {
        self.builder
            .ins()
            .load(self.pointer, MemFlagsData::trusted(), base, offset as i32)
    }

    fn invoke(
        &mut self,
        signature: ir::SigRef,
        target: ir::Value,
        args: &[ir::Value],
    ) -> ir::Value {
        let call = self.builder.ins().call_indirect(signature, target, args);
        self.builder.inst_results(call)[0]
    }

    fn poll(&mut self, site: PollSite) {
        let signature = import_callback(&mut self.builder, [self.pointer; 2], types::I32);
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, poll));
        let site = self
            .builder
            .ins()
            .iconst(self.pointer, site.encode() as i64);
        let status = self.invoke(signature, callback, &[self.runtime, site]);
        self.check_status(status);
    }

    fn check_status(&mut self, status: ir::Value) {
        let failed =
            self.builder
                .ins()
                .icmp_imm_s(IntCC::NotEqual, status, i64::from(JIT_STATUS_OK));

        let next = self.builder.create_block();
        // A successful slow callback still needs to restore its result
        // before joining the hot path. Keep that private continuation cold.
        if self
            .builder
            .current_block()
            .is_some_and(|block| self.builder.func.layout.is_cold(block))
        {
            self.builder.set_cold_block(next);
        }
        self.builder
            .ins()
            .brif(failed, self.error, &[status.into()], next, &[]);
        self.builder.switch_to_block(next);
    }

    fn result_word(&mut self, slot: JitSlot) -> Result<ir::Value, BackendCompileError> {
        match slot {
            JitSlot::Empty => Ok(self.builder.ins().iconst(types::I64, 0)),
            JitSlot::Scalar(src) => self.read_bits(src),
            JitSlot::Root(src) => self.load_root(src),
        }
    }

    // A successful poll preserves the activation. A stateful continuation
    // may have a different bank and new local results even on the cold edge.
    fn resume(&mut self, status: ir::Value) -> Result<(), BackendCompileError> {
        self.check_status(status);
        self.refresh_roots()
    }

    fn return_value(&mut self, pc: usize, slot: JitSlot) -> Result<(), BackendCompileError> {
        self.publish_copies()?;
        if let Some(out) = self.out {
            // The C entry publishes a reference only by its verified PC.
            if let JitSlot::Scalar(src) = slot {
                let value = self.read_bits(src)?;
                self.builder
                    .ins()
                    .store(MemFlagsData::trusted(), value, out, 0);
            }
            let pc = self.builder.ins().iconst(self.pointer, pc as i64);
            abi::publish(&mut self.builder, self.vmctx, pc);
        } else {
            let bits = self.result_word(slot)?;
            let code = self.builder.ins().iconst(types::I64, pc as i64);
            self.builder.ins().return_(&[bits, code]);
        }
        Ok(())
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

    // Packed payloads use integer bits of the native register width.
    // Only a Runtime word needs conversion to the full carrier.
    fn scalar_bits(&mut self, ty: ValueType, value: ir::Value) -> ir::Value {
        let width = match ty {
            ValueType::F32 => types::I32,
            ValueType::F64 => types::I64,
            _ => return value,
        };
        self.builder
            .ins()
            .bitcast(width, MemFlagsData::new(), value)
    }

    fn pack_scalar(&mut self, ty: ValueType, value: ir::Value) -> ir::Value {
        let bits = self.scalar_bits(ty, value);
        match ty {
            ValueType::I64 | ValueType::U64 | ValueType::F64 => bits,
            ValueType::I32 => self.builder.ins().sextend(types::I64, bits),
            ValueType::F32 | ValueType::Unit | ValueType::Bool | ValueType::Char => {
                self.builder.ins().uextend(types::I64, bits)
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
