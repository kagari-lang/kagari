//! Lower verified Compact bodies to the shared native entry ABI.
mod allocation;
mod call;
mod direct;
mod flow;
mod invariants;
mod managed;
mod numeric;
mod operands;
mod ranges;
mod recursion;
mod region;
mod roots;

use self::{
    call::CallLowering,
    direct::DirectCalls,
    flow::{Edge, Flow, SwitchEdges},
    recursion::Kernel,
    region::{Failure, Region},
    roots::Root,
};
use super::{
    abi::{self, Entry},
    banks, check_cancel,
    origins::{Maps, Output},
    plan::{self, Compilation, Expansion, InlineLoop, Plan},
};
use crate::internal_error;
use cranelift_codegen::{
    CodegenResult, Context,
    control::ControlPlane,
    ir::{self, InstBuilder, MemFlagsData, Opcode, SourceLoc, condcodes::IntCC, types},
    isa::TargetIsa,
    settings::OptLevel,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use cranelift_module::{FuncId, Linkage, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::graph::Polls, diagnostic::BackendCompileError, object::ObjectBody};
use kagari_exec::{
    abi::{
        native_call::{EXECUTION_CANCELLATION, JIT_STATUS_OK},
        representation::ValueType,
    },
    heap::ArrayKind,
    jit::{
        CallArgs, JitBody, JitInstruction, JitSlot, JitTrap, JitTrapOrigin, JitVmCtx, PollSite,
        ScalarCondition, ScalarOperand, ScalarTerminator, Transfer,
        origins::{Part, Position, Transition},
    },
    layout::transport::ScalarGroup,
    operations::LoopPredicate,
};
use kagari_types::arithmetic::{IntegerBinaryOp, OverflowPolicy};
use std::{collections::BTreeMap, mem::offset_of, ops::Range};

// Ordered reference and scalar prefixes from one live closure.
#[derive(Default)]
struct Captures {
    refs: Vec<ir::Value>,
    scalars: Vec<ir::Value>,
}

pub(crate) fn define(
    module: &mut impl Module,
    symbol: Option<&str>,
    body: &JitBody,
    cancel: &CancellationToken,
) -> Result<(FuncId, ObjectBody), BackendCompileError> {
    let plan = Plan::new(Plan::direct_heap(module), Polls::collect(body));
    let code = define_linked(
        module,
        Output::Standalone(symbol),
        body,
        cancel,
        &plan,
        &[],
        &Compilation::default(),
    )?;
    Ok((code.id, code.bounds))
}

#[derive(Clone, Copy)]
pub(super) struct Definition {
    pub(super) id: FuncId,
    pub(super) bounds: ObjectBody,
    pub(super) core_stack: Option<u32>,
}

pub(super) fn define_linked(
    module: &mut impl Module,
    mut output: Output<'_>,
    body: &JitBody,
    cancel: &CancellationToken,
    plan: &Plan,
    bodies: &[Option<JitBody>],
    compilation: &Compilation,
) -> Result<Definition, BackendCompileError> {
    if body.param_count > body.slots.len() || body.ref_count > body.refs.len() {
        return Err(internal_error("Compact JIT parameters exceed slot count"));
    }
    let symbol = output.symbol();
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
    let kernel = Kernel::prepare(module, &mut context.func, body, plan, &mut output, cancel)?;
    let direct_calls =
        DirectCalls::new(plan, &compilation.plans, module, &mut context.func, cancel)?;
    let mut frontend = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
    let prologue = builder.create_block();
    builder.append_block_params_for_function_params(prologue);
    builder.switch_to_block(prologue);
    let vmctx = builder.block_params(prologue)[0];
    // For a public entry the last parameter is always the caller's out
    // address. Private signatures append it only for grouped results.
    let group_out = body.group_result.is_some().then(|| {
        *builder
            .block_params(prologue)
            .last()
            .expect("group result address")
    });
    let (ingress, out, credit) = if let Some(core) = declared {
        (
            Ingress::Core {
                block: prologue,
                receiver: !core.framed() && body.scalar_receiver,
                environment: core.environment,
            },
            None,
            core.framed().then(|| builder.block_params(prologue)[1]),
        )
    } else {
        let params = builder.block_params(prologue);
        (
            Ingress::Bank(params[1]),
            Some(params[2]),
            Some(abi::credit(&mut builder, vmctx)),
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

    let calls = CallLowering::new(&mut builder, credit, body)?;

    let root_base = credit.map(|_| builder.declare_var(pointer));
    let pending = declared.filter(|core| core.framed()).map(|_| {
        let depth = builder.declare_var(pointer);
        let params = builder.block_params(prologue);
        let (base, count) = (params[2], params[3]);
        builder.def_var(root_base.expect("framed entry"), base);
        builder.def_var(depth, count);
        depth
    });
    let cancel_flag = plan.polls.active().then(|| {
        builder.ins().load(
            pointer,
            MemFlagsData::trusted().with_readonly(),
            vmctx,
            offset_of!(JitVmCtx, cancel_flag) as i32,
        )
    });
    let mut lower = BodyLowering {
        cancel_flag,
        pending,
        maps: output.maps(),
        plan,
        cancel,
        flow: Flow::new(
            &mut builder,
            body,
            &plan.summary.packed_joins,
            ingress,
            cancel,
        )?,
        root_base,
        root_bindings: Vec::new(),
        fields: Vec::new(),
        sync_masks: Vec::new(),
        outgoing_refs: banks::root_window(body, pointer)?,
        private_outgoing: declared.is_some_and(|core| core.framed())
            && !EXECUTION_CANCELLATION
            && body.outgoing_refs != 0,
        staged_end: 0,
        builder,
        overflow: body.overflow,
        vmctx,
        pointer,
        runtime,
        calls,
        site_signature: None,
        direct_calls,
        region: None,
        array_lengths: BTreeMap::new(),
        loop_loads: (symbol.is_none() && (expansion == Expansion::Loop || body.has_loop()))
            .then(Vec::new),
        bodies,
        module,
        compilation,
        out,
        group_out,
        error,
    };
    lower.emit_body(body, ingress, kernel.as_ref(), cancel)?;
    lower.builder.finalize(target);
    let loads = lower.loop_loads;
    ranges::simplify(&mut context.func, cancel)?;
    check_cancel(cancel)?;
    if symbol.is_none() {
        optimize_managed(expansion, loads.as_deref(), &mut context, module.isa())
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
    let part = if declared.is_some() {
        Part::Core
    } else {
        Part::Entry
    };
    let mut bounds = abi::emit(module, context, id, &mut output, part)?;
    if let Some(kernel) = kernel {
        kernel.include(&mut bounds)?;
    }
    let core_stack = declared.map(|_| bounds.stack_bytes);
    let (id, bounds) = if let Some(core) = declared {
        check_cancel(cancel)?;
        abi::adapter(module, body, core, &plan.entry, bounds, &mut output, cancel)?
    } else {
        (id, bounds)
    };
    Ok(Definition {
        id,
        bounds,
        core_stack,
    })
}

// A substituted region can introduce loops and repeated guards even
// when the original caller has no back edge or also calls other bodies.
fn optimize_managed(
    expansion: Expansion,
    loop_loads: Option<&[invariants::Load]>,
    context: &mut Context,
    isa: &dyn TargetIsa,
) -> CodegenResult<()> {
    let expanded = expansion != Expansion::None;
    let has_loop = loop_loads.is_some();
    let egraph = isa.flags().opt_level() == OptLevel::None
        && (expanded || has_loop)
        && needs_egraph(&context.func, expanded, has_loop);
    let loads = loop_loads.unwrap_or_default();
    if !egraph && loads.is_empty() {
        return Ok(());
    }
    optimize_graph(context, isa, loads, egraph)
}

fn needs_egraph(func: &ir::Function, expanded: bool, has_loop: bool) -> bool {
    let mut guards = 0;
    let mut word_test = false;
    for block in &func.layout {
        for inst in func.layout.block_insts(block) {
            let data = &func.dfg.insts[inst];
            match data.opcode() {
                // Do not introduce reciprocal expansion on hot remainders.
                Opcode::Urem | Opcode::Srem | Opcode::Udiv | Opcode::Sdiv => return false,
                Opcode::Call if !expanded => return false,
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
    guards >= 2 || (expanded || word_test) && has_loop
}

fn optimize_graph(
    context: &mut Context,
    isa: &dyn TargetIsa,
    loads: &[invariants::Load],
    egraph: bool,
) -> CodegenResult<()> {
    // Follow Cranelift 0.137's e-graph preconditions. JITModule still
    // owns code emission and all relocations.
    context.flowgraph();
    context.eliminate_unreachable_code(isa)?;
    context.remove_constant_phis(isa)?;
    context.func.dfg.resolve_all_aliases();
    context.compute_loop_analysis();
    invariants::place(context, loads);
    if !egraph {
        return Ok(());
    }
    ranges::order_exits(context);
    context.egraph_pass(isa, &mut ControlPlane::default())?;
    ranges::fold_proven_edges(context);
    invariants::move_guards(context);
    Ok(())
}

/// A failed guard either reports its exact word or replays the untouched call.
#[derive(Clone, Copy)]
enum Exit {
    Trap(usize),
    Miss(ir::Block),
}

enum Guard {
    FailIf(ir::Value),
    Require(ir::Value),
}

#[derive(Clone, Copy)]
enum Ingress {
    Bank(ir::Value),
    Core {
        block: ir::Block,
        receiver: bool,
        environment: Option<abi::Environment>,
    },
}

struct BodyLowering<'a> {
    cancel_flag: Option<ir::Value>,
    maps: Option<&'a mut Maps>,
    plan: &'a Plan,
    // Collect lifetime-scoped loads only in bodies that can contain loops.
    loop_loads: Option<Vec<invariants::Load>>,
    cancel: &'a CancellationToken,
    flow: Flow<'a>,
    builder: FunctionBuilder<'a>,
    overflow: OverflowPolicy,
    root_base: Option<Variable>,
    pending: Option<Variable>,
    root_bindings: Vec<Root>,
    fields: Vec<Box<[Variable]>>,
    sync_masks: Vec<u64>,
    outgoing_refs: Range<u32>,
    private_outgoing: bool,
    staged_end: u32,
    vmctx: ir::Value,
    pointer: ir::Type,
    runtime: ir::Value,
    calls: CallLowering,
    site_signature: Option<ir::SigRef>,
    direct_calls: DirectCalls,
    region: Option<Region>,
    array_lengths: BTreeMap<u32, Variable>,
    bodies: &'a [Option<JitBody>],
    module: &'a dyn Module,
    compilation: &'a Compilation,
    out: Option<ir::Value>,
    group_out: Option<ir::Value>,
    error: ir::Block,
}

impl<'a> BodyLowering<'a> {
    fn emit_body(
        &mut self,
        body: &JitBody,
        ingress: Ingress,
        kernel: Option<&Kernel>,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.enter_roots(body, &ingress)?;
        let first = match ingress {
            Ingress::Core {
                environment: Some(env),
                ..
            } => env.scalars,
            _ => 0,
        };
        for index in first..body.param_count {
            check_cancel(cancel)?;
            let (ty, var) = self.flow.value(index as u32)?;
            let value = match ingress {
                Ingress::Core {
                    block,
                    receiver: true,
                    ..
                } if index == 0 => {
                    let bits = self.builder.block_params(block)[1];
                    abi::unpack_scalar(&mut self.builder, ty, bits)?
                }
                Ingress::Core { block, .. } => {
                    let params = self.builder.block_params(block);
                    let end = params.len() - usize::from(self.group_out.is_some());
                    params[end - (body.param_count - index)]
                }
                Ingress::Bank(args) => abi::load_parameter(
                    &mut self.builder,
                    args,
                    index,
                    ty,
                    MemFlagsData::trusted(),
                )?,
            };
            self.builder.def_var(var, value);
        }
        if let Some(kernel) = kernel {
            self.enter_tree(kernel)?;
        }
        // The ABI arguments may point into Scratch, which helpers can grow.
        // Back edges and self-tail restarts bypass these ingress loads.
        if let Entry::Guarded {
            successor,
            test,
            on_true,
        } = self.plan.entry
        {
            let Ingress::Core { block, .. } = ingress else {
                return Err(internal_error("missing guarded core"));
            };
            let passed = self.builder.block_params(block)[4];
            // A successful predicate also defines its ordinary SSA result.
            // Later uses, including join columns, see the same boolean.
            let (_, var) = self.flow.value(test)?;
            let value = self.builder.ins().iconst(types::I8, i64::from(on_true));
            self.builder.def_var(var, value);
            self.builder.ins().brif(
                passed,
                self.flow.block(successor)?,
                &[],
                self.flow.block(0)?,
                &[],
            );
        } else {
            self.entry()?;
        }
        let mut recovery_budget = plan::RECOVERY_BUDGET;
        for (index, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            self.flow
                .enter(&mut self.builder, index, self.flow.blocks[index], cancel)?;
            self.staged_end = self.staged_limit(block.staged_entry)?;
            let outgoing = self.successor_limit(body, &block.terminator, cancel)?;
            if self.plan.direct_heap
                && block.staged_entry == 0
                && outgoing == self.outgoing_refs.start
                && let Some(path) = InlineLoop::select(body, index, &mut recovery_budget)
            {
                self.inline_loop(body, index, path, cancel)?;
                continue;
            }
            self.instructions(&block.instructions, cancel)?;
            self.initialize_to(outgoing)?;
            self.terminator(index, &block.terminator, cancel)?;
        }
        self.builder.switch_to_block(self.error);
        let status = self.builder.block_params(self.error)[0];
        if self.out.is_some() {
            self.builder.ins().return_(&[status]);
        } else {
            let empty = self.builder.ins().iconst(types::I64, 0);
            self.return_failure(status, empty);
        }
        // Later blocks and generated switch/loop edges can add predecessors.
        self.builder.seal_all_blocks();
        Ok(())
    }

    // Neither an expanded trap nor a failing leaf has a child frame
    // to resume. Expose the physical caller and propagate the exact
    // origin to its adapter or the parent's existing finish edge.
    fn terminal_failure(
        &mut self,
        pc: usize,
        status: ir::Value,
        origin: ir::Value,
    ) -> Result<(), BackendCompileError> {
        self.publish_roots(pc)?;
        self.prepare_outgoing()?;
        self.expose_frame();
        self.return_failure(status, origin);
        Ok(())
    }

    fn return_failure(&mut self, status: ir::Value, origin: ir::Value) {
        if self.out.is_some() {
            self.builder.ins().store(
                MemFlagsData::trusted(),
                origin,
                self.vmctx,
                offset_of!(JitVmCtx, trap_origin) as i32,
            );
            self.builder.ins().return_(&[status]);
        } else {
            let word = self.builder.ins().uextend(types::I64, status);
            let failure = self.builder.ins().ishl_imm_u(word, 32);
            let failure = if self.pending.is_some() {
                abi::framed_control(&mut self.builder, failure)
            } else {
                failure
            };
            self.builder.ins().return_(&[origin, failure]);
        }
    }

    fn copy_scalar(&mut self, dst: u32, src: u32) -> Result<(), BackendCompileError> {
        let (ty, value) = self.read(src)?;
        self.write(dst, ty, value)
    }

    fn instructions(
        &mut self,
        ops: &[JitInstruction],
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let mut previous = None;
        let mut remaining = ops.iter().peekable();
        while let Some(instruction) = remaining.next() {
            check_cancel(cancel)?;
            if let JitInstruction::Direct(factory) = instruction
                && let Some(placement) = self.plan.placements.get(&factory.pc)
                && let Some(JitInstruction::Direct(consumer)) = remaining.peek().copied()
                && self.placed(factory, consumer, placement, cancel)?
            {
                let next = remaining.next().expect("paired consumer");
                self.consumed(next);
                previous = Some(next);
                continue;
            }
            self.instruction(instruction, previous, cancel)?;
            previous = Some(instruction);
            self.consumed(instruction);
        }
        Ok(())
    }

    fn instruction(
        &mut self,
        instruction: &JitInstruction,
        previous: Option<&JitInstruction>,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match *instruction {
            JitInstruction::Constant { dst, bits } => {
                let (ty, _) = self.flow.value(dst)?;
                if (ty == ValueType::Unit && bits != 0) || (ty == ValueType::Bool && bits > 1) {
                    return Err(internal_error("invalid Compact JIT scalar constant"));
                }
                let value = abi::scalar_constant(&mut self.builder, ty, bits)?;
                self.write(dst, ty, value)?;
            }
            JitInstruction::Copy { dst, src } => self.copy_scalar(dst, src)?,
            // A nested direct call in an expanded region always executes
            // the selected child. Top-level misses may call a successor.
            JitInstruction::Field {
                transfer: Transfer::ReadScalar(dst),
                prior: Some(src),
                ..
            } if self.plan.binds_direct(previous, self.region.is_some()) => {
                self.copy_scalar(dst, src)?;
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
                ..
            } => {
                let lhs = self.operand(lhs)?;
                let rhs = rhs.map(|operand| self.operand(operand)).transpose()?;
                let (ty, value) = self.numeric(self.guard_exit(pc), op, lhs, rhs)?;
                self.write(dst, ty, value)?;
            }
            JitInstruction::Array {
                pc,
                bounds,
                receiver,
                index,
                storage,
                transfer,
            } => self.array(pc, receiver, index, storage, transfer, bounds)?,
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
            JitInstruction::Enum { pc, dst, operation } => self.enumeration(pc, dst, operation)?,
            JitInstruction::Field {
                pc,
                receiver,
                layout,
                transfer,
                ..
            } => self.field(pc, receiver, layout, transfer)?,
            JitInstruction::ClearRoot { dst } => {
                let vacant = self.builder.ins().iconst(self.pointer, 0);
                self.store_root(dst, vacant)?;
            }
            JitInstruction::CopyRoot { dst, src } => self.copy_root(dst, src)?,
            JitInstruction::StageRoot { dst, src } => self.stage_copy(dst, src)?,
            JitInstruction::Call(site) => self.ordinary_call(site, cancel)?,

            JitInstruction::Dispatch(ref group) => self.dispatch(group, cancel)?,
            JitInstruction::Direct(ref site) => self.direct(site, None, cancel)?,
            JitInstruction::Inline(ref site) => self.inline_call(site, cancel)?,
            JitInstruction::Allocate(ref plan) => self.allocate(plan)?,
            JitInstruction::BindArrayLength { root, length } => {
                self.bind_array_length(root, length)?
            }
            JitInstruction::Primitive { pc, kind, args } => self.primitive(pc, kind, args)?,
            JitInstruction::Construct(site) => self.window_effect(site.pc as usize, site.args)?,
            JitInstruction::Concat { pc, args, .. } => self.window_effect(pc, args)?,
            JitInstruction::ArrayRepeat {
                pc,
                dst,
                value: JitSlot::Root(src),
                count,
                storage,
            } if self.plan.may_reserve && storage.physical() == ArrayKind::Ref => {
                self.repeat_ref(pc, dst, src, count)?
            }
            JitInstruction::ArrayRepeat {
                pc,
                dst,
                value,
                count,
                storage,
            } => {
                if let JitSlot::Group(words, root) = value {
                    let (ScalarGroup::Two(ids), None) = (words, root) else {
                        return Err(internal_error("invalid wide repeat input"));
                    };
                    self.check_wide_array(storage, ids)?;
                }
                self.frame_effect(
                    pc,
                    [value, JitSlot::Scalar(count), JitSlot::Empty],
                    JitSlot::Root(dst),
                )?;
            }
            JitInstruction::Effect { pc, inputs, output } => {
                self.frame_effect(pc as usize, inputs, output)?
            }
        }
        Ok(())
    }

    fn terminator(
        &mut self,
        from: usize,
        terminator: &ScalarTerminator,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        match *terminator {
            ScalarTerminator::Jump { target, .. } => {
                if let Some(site) = self.operation_plan().polls.edge(from) {
                    self.poll(site)?;
                }
                self.edge(from, target)?.jump(&mut self.builder);
            }
            ScalarTerminator::Branch { condition, yes, no } => {
                if let Some((id, unmatched)) = self.flow.pending_branch.take() {
                    debug_assert!(matches!(condition, ScalarCondition::Truthy(test) if test == id));
                    self.edge(from, yes)?.jump(&mut self.builder);
                    self.builder.switch_to_block(unmatched);
                    let zero = self.builder.ins().iconst(types::I8, 0);
                    self.write(id, ValueType::Bool, zero)?;
                    self.edge(from, no)?.jump(&mut self.builder);
                    return Ok(());
                }
                let (yes, no) = (self.edge(from, yes)?, self.edge(from, no)?);
                let condition = self.condition(condition)?;
                Edge::branch(&mut self.builder, condition, &yes, &no);
            }
            ScalarTerminator::Switch {
                slot,
                ref cases,
                default,
            } => self.switch(from, slot, cases, default, cancel)?,
            ScalarTerminator::Select(ref select) => {
                let key = self.read_as(select.slot, ValueType::I32)?;
                let mut edges = SwitchEdges::default();
                let default = edges.target(self, from, select.default)?;
                let value = self.compilation.tables.read(
                    self.module,
                    &mut self.builder,
                    select,
                    key,
                    default,
                    cancel,
                )?;
                let [first, second] = select.dst;
                self.write(first, ValueType::I32, value)?;
                if first != second {
                    self.write(second, ValueType::I32, value)?;
                }
                self.edge(from, select.target)?.jump(&mut self.builder);
                edges.finish(self)?;
            }
            ScalarTerminator::ForLoop {
                predicate,
                pc,
                index,
                next,
                limit,
                step,
                back,
                exit,
            } => {
                let pc = pc as usize;
                let again = self.loop_step(pc, index, next, limit, step, predicate)?;
                // Both edges observe the committed increment. Only the
                // taken backedge has a cancellation site.
                let back = self.edge(from, back)?;
                let exit = self.edge(from, exit)?;
                if let Some(site) = self.operation_plan().polls.edge(from) {
                    let taken = Edge::plain(self.builder.create_block());
                    Edge::branch(&mut self.builder, again, &taken, &exit);
                    self.builder.switch_to_block(taken.block);
                    self.poll(site)?;
                    back.jump(&mut self.builder);
                } else {
                    Edge::branch(&mut self.builder, again, &back, &exit);
                }
            }
            ScalarTerminator::Return { pc, value } => self.return_value(pc, value)?,
            ScalarTerminator::NativeFailure { pc, .. }
                if self.plan.expansion != Expansion::None =>
            {
                self.fault_label(JitTrap::NativeFailure, pc);
                self.trap(JitTrap::NativeFailure, pc)?;
            }
            ScalarTerminator::NativeFailure {
                pc: call,
                trap_pc: pc,
            } => {
                self.prepare_outgoing()?;
                self.replay(call, CallArgs::default(), JitSlot::Empty, false, cancel)?;
                self.fault_label(JitTrap::Trap, pc);
                self.trap(JitTrap::Trap, pc)?;
            }
            ScalarTerminator::Trap { pc } => {
                self.fault_label(JitTrap::Trap, pc);
                self.trap(JitTrap::Trap, pc)?;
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
        from: usize,
        slot: u32,
        cases: &[(u64, usize)],
        default: usize,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        let mut edges = SwitchEdges::default();
        let default = edges.target(self, from, default)?;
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
            switch.set_entry(key, edges.target(self, from, target)?);
        }
        switch.emit(&mut self.builder, bits, default);
        edges.finish(self)
    }

    // An expansion keeps its original graph, definition IDs and word PCs.
    fn operation_plan(&self) -> &Plan {
        self.region
            .as_ref()
            .map_or(self.plan, |region| &self.compilation.plans[region.target])
    }

    // A private expansion can only recover at its original caller.
    fn guard_exit(&self, pc: usize) -> Exit {
        match self.region.as_ref().map(|region| region.failure) {
            Some(Failure::Replay(miss)) => Exit::Miss(miss),
            _ => Exit::Trap(pc),
        }
    }

    fn loop_step(
        &mut self,
        pc: usize,
        index: u32,
        dst: u32,
        limit: u32,
        step: i32,
        predicate: LoopPredicate,
    ) -> Result<ir::Value, BackendCompileError> {
        let (ty, value) = self.read(index)?;
        if !matches!(ty, ValueType::I32 | ValueType::I64) {
            return Err(internal_error("Compact JIT loop index requires I32 or I64"));
        }
        let step = self
            .builder
            .ins()
            .iconst(abi::scalar_type(ty)?, i64::from(step));
        let next = self.arithmetic(self.guard_exit(pc), IntegerBinaryOp::Add, true, value, step)?;
        self.write(dst, ty, next)?;
        let limit = self.read_as(limit, ty)?;
        let condition = match predicate {
            LoopPredicate::Less => IntCC::SignedLessThan,
            LoopPredicate::NotEqual => IntCC::NotEqual,
        };
        Ok(self.builder.ins().icmp(condition, next, limit))
    }

    fn position(&mut self, pc: usize) -> Option<(&mut Maps, u32)> {
        let maps = self.maps.as_deref_mut()?;
        let (body, caller) = self
            .region
            .as_ref()
            .map_or((maps.body, None), |r| (r.target as u32, r.caller));
        let index = maps.position(Position {
            body,
            word: pc as u32,
            caller,
        });
        Some((maps, index))
    }

    fn fault_label(&mut self, trap: JitTrap, pc: usize) {
        if let Some((maps, position)) = self.position(pc) {
            let label = maps.fault(trap, position);
            self.builder.set_srcloc(label);
        }
    }

    fn trap(&mut self, trap: JitTrap, pc: usize) -> Result<(), BackendCompileError> {
        let status = trap
            .status(pc)
            .ok_or_else(|| internal_error("Compact word PC exceeds native status range"))?;
        let status = self.builder.ins().iconst(types::I32, i64::from(status));
        if let Some(region) = &self.region {
            let Failure::Trap { exit, caller_pc } = region.failure else {
                return Err(internal_error("terminal trap in speculative expansion"));
            };
            let origin = JitTrapOrigin::encode(region.target, caller_pc)
                .ok_or_else(|| internal_error("invalid expanded trap origin"))?;
            let origin = self.builder.ins().iconst(types::I64, origin as i64);
            self.builder
                .ins()
                .jump(exit, &[status.into(), origin.into()]);
        } else {
            self.publish_roots(pc)?;
            self.prepare_outgoing()?;
            self.expose_frame();
            self.builder.ins().jump(self.error, &[status.into()]);
        }
        self.builder.set_srcloc(SourceLoc::default());
        Ok(())
    }

    fn guard(
        &mut self,
        trap: JitTrap,
        exit: Exit,
        condition: Guard,
    ) -> Result<(), BackendCompileError> {
        let failed = match exit {
            Exit::Trap(pc) => {
                self.fault_label(trap, pc);
                self.builder.create_block()
            }
            Exit::Miss(miss) => miss,
        };
        let next = self.builder.create_block();
        let (condition, yes, no) = match condition {
            Guard::FailIf(value) => (value, failed, next),
            Guard::Require(value) => (value, next, failed),
        };
        self.builder.ins().brif(condition, yes, &[], no, &[]);
        if let Exit::Trap(pc) = exit {
            // Materialize the status and word PC only on a taken failure.
            self.builder.set_cold_block(failed);
            self.builder.switch_to_block(failed);
            self.trap(trap, pc)?;
        }
        self.builder.switch_to_block(next);
        Ok(())
    }

    // Pointer-sized context fields and linked heap words on 64-bit targets.
    // Reload at the point of use. Stateful calls can relocate the banks.
    fn header_word(&mut self, base: ir::Value, offset: usize) -> ir::Value {
        self.builder
            .ins()
            .load(self.pointer, MemFlagsData::trusted(), base, offset as i32)
    }

    fn mark_call(&mut self, call: ir::Inst, site: Transition) {
        if let Some(maps) = &mut self.maps {
            maps.tag(self.builder.func, call, site);
        }
    }

    fn transfer(
        &mut self,
        site: Transition,
        signature: ir::SigRef,
        target: ir::Value,
        args: &[ir::Value],
    ) -> ir::Value {
        // Finish observes the child, even on failure. Never overwrite
        // its publication with the suspended caller's old addresses.
        if matches!(site, Transition::Call(_) | Transition::Effect(_)) {
            self.expose_frame();
        }
        let call = self.builder.ins().call_indirect(signature, target, args);
        self.mark_call(call, site);
        self.builder.inst_results(call)[0]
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

    // Effect and poll callbacks both receive the Runtime state and one
    // pointer-sized site. A signature belongs to this CLIF function only.
    fn site_callback(&mut self) -> ir::SigRef {
        *self.site_signature.get_or_insert_with(|| {
            abi::import_callback(
                self.module,
                &mut self.builder,
                [self.pointer; 2],
                types::I32,
            )
        })
    }

    fn poll(&mut self, site: PollSite) -> Result<(), BackendCompileError> {
        // CLIF 0.137 exposes only SC atomic loads. Keep the pointer in
        // the prologue and issue a single byte load at each dynamic site.
        let flag = self.cancel_flag.expect("enabled poll");
        let requested = self
            .builder
            .ins()
            .atomic_load(types::I8, MemFlagsData::trusted(), flag);
        let slow = self.builder.create_block();
        let resume = self.builder.create_block();
        self.builder.set_cold_block(slow);
        self.builder.ins().brif(requested, slow, &[], resume, &[]);
        self.builder.switch_to_block(slow);
        let (PollSite::Instruction(pc) | PollSite::ForLoopBackEdge(pc)) = site;
        self.publish_roots(pc)?;
        let signature = self.site_callback();
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, poll));
        let origin = match site {
            PollSite::Instruction(pc) => Transition::Poll(pc as u32),
            PollSite::ForLoopBackEdge(pc) => Transition::ForLoopBackEdge(pc as u32),
        };
        let encoded = self
            .builder
            .ins()
            .iconst(self.pointer, site.encode() as i64);
        let saved = self.expose_poll();
        let status = self.transfer(origin, signature, callback, &[self.runtime, encoded]);
        self.check_status(status);
        self.restore_poll(saved);
        self.builder.ins().jump(resume, &[]);
        self.builder.switch_to_block(resume);
        Ok(())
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

    // A successful poll preserves the activation. A stateful continuation
    // may have a different bank and new local results even on the cold edge.
    fn resume(&mut self, pc: usize, status: ir::Value) -> Result<(), BackendCompileError> {
        self.check_status(status);
        self.refresh_roots(pc)
    }

    fn return_value(&mut self, pc: usize, slot: JitSlot) -> Result<(), BackendCompileError> {
        self.flow.check_group(slot, self.flow.body.group_result)?;
        if let JitSlot::Root(id) | JitSlot::Group(_, Some(id)) = slot {
            self.publish_result(self.flow.root(id)?)?;
        }
        if let JitSlot::Group(ids, _) = slot {
            let out = self
                .group_out
                .ok_or_else(|| internal_error("missing group result address"))?;
            // Packing scalar bits cannot fault or invoke a callback.
            for (index, &src) in ids.as_slice().iter().enumerate() {
                let bits = self.read_bits(src)?;
                self.builder.ins().store(
                    MemFlagsData::trusted(),
                    bits,
                    out,
                    (index * size_of::<u64>()) as i32,
                );
            }
        }
        if let Some(out) = self.out {
            // The C entry publishes a reference only by its verified PC.
            if let JitSlot::Scalar(src) = slot {
                let value = self.read_bits(src)?;
                self.builder
                    .ins()
                    .store(MemFlagsData::trusted(), value, out, 0);
            }
            let pc = self.builder.ins().iconst(self.pointer, pc as i64);
            abi::publish(&mut self.builder, self.vmctx, pc, out, self.flow.body);
        } else {
            let mut control = pc as i64;
            let bits = match slot {
                JitSlot::Empty | JitSlot::Group(_, None) => {
                    self.builder.ins().iconst(types::I64, 0)
                }
                JitSlot::Scalar(src) => self.read_bits(src)?,
                JitSlot::Root(src) | JitSlot::Group(_, Some(src)) => {
                    let home = self.flow.root(src)?;
                    if self.root_base.is_none() {
                        // The C adapter alone needs the physical destination.
                        control |= i64::from(home) << 32;
                    }
                    self.load_root_at(home)?
                }
            };
            let code = self.builder.ins().iconst(types::I64, control);
            let code = if let Some(depth) = self.pending {
                let pending = self.builder.use_var(depth);
                let code = abi::framed_control(&mut self.builder, code);
                let private = self.builder.ins().iconst(types::I64, 0);
                self.builder.ins().select(pending, private, code)
            } else {
                code
            };
            self.builder.ins().return_(&[bits, code]);
        }
        Ok(())
    }

    fn read(&mut self, index: u32) -> Result<(ValueType, ir::Value), BackendCompileError> {
        // Definite initialization on reachable paths is proved by Compact verification.
        self.flow.read(&mut self.builder, index)
    }

    fn read_as(
        &mut self,
        index: u32,
        expected: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        let (ty, value) = self.read(index)?;
        if ty != expected {
            return Err(internal_error("mismatched Compact JIT operand type"));
        }
        Ok(value)
    }

    fn write(
        &mut self,
        index: u32,
        ty: ValueType,
        value: ir::Value,
    ) -> Result<(), BackendCompileError> {
        let (slot_ty, var) = self.flow.value(index)?;
        if slot_ty != ty {
            return Err(internal_error("mismatched Compact JIT destination type"));
        }
        self.builder
            .try_def_var(var, value)
            .map_err(|_| internal_error("mismatched CLIF type for Compact JIT destination"))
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
