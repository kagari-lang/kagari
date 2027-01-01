//! Lower verified Compact bodies to the shared native entry ABI.
mod allocation;
mod call;
mod direct;
mod emit;
mod flow;
mod managed;
mod operands;
mod payload;
mod preflight;
mod roots;

use self::{
    call::CallLowering,
    direct::DirectCalls,
    flow::{Edge, Flow, SwitchEdges},
    roots::Root,
};
use super::{
    Link, abi, banks, check_cancel,
    origins::{Maps, Output},
    plan::{Compilation, Plan},
};
use crate::internal_error;
use cranelift_codegen::{
    CodegenResult, CompiledCode, Context,
    control::ControlPlane,
    ir::{self, InstBuilder, MemFlagsData, SourceLoc, condcodes::IntCC, types},
    isa::TargetIsa,
    settings::OptLevel,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use cranelift_module::{FuncId, Module};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_codegen::{
    compact::{
        graph::{ObjectInput, Poll},
        guards::BranchChange,
        physical::{
            access,
            call::{self as handoff, Admission, Environment},
            enumeration, numeric,
        },
    },
    diagnostic::BackendCompileError,
    object::ObjectBody,
};
#[cfg(feature = "jit-call-controls")]
use kagari_exec::jit::timing;
use kagari_exec::{
    abi::{native_call::JIT_STATUS_OK, representation::ValueType},
    heap::ArrayKind,
    jit::{
        CallArgs, JitBody, JitInstruction, JitSlot, JitTrap, JitTrapOrigin, JitVmCtx, PollSite,
        ScalarCondition, ScalarOperand, ScalarTerminator,
        origins::{Part, Position, Transition},
        working::WorkingSet,
    },
    operations::LoopPredicate,
};
use kagari_types::arithmetic::OverflowPolicy;
use std::{collections::BTreeMap, mem::offset_of, ops::Range};

// Ordered reference and scalar prefixes from one live closure.
#[derive(Default)]
struct Captures {
    refs: Vec<ir::Value>,
    scalars: Vec<ir::Value>,
}

/// Standalone object entries use the context ABI for every external call.
/// No declaration or relocation depends on a worker-local function ID.
pub(crate) fn compile_object_body(
    module: &mut impl Module,
    installed: bool,
    input: ObjectInput,
    cancel: &CancellationToken,
) -> Result<(ir::Function, CompiledCode, ObjectBody), BackendCompileError> {
    let _stage = observe::span("aot.compile");
    let mut plan = Plan::new(Plan::direct_heap(module), input.has_polls, input.guards);
    plan.installed = installed;
    let mut context = module.make_context();
    lower_context(
        module,
        &mut Output::Standalone,
        &input.body,
        cancel,
        &plan,
        &mut context,
        &Compilation::default(),
    )?;
    drop(plan);
    drop(input.body);
    context
        .compile(module.isa(), &mut ControlPlane::default())
        .map_err(|error| internal_error(format!("define Compact native body: {error:?}")))?;
    let code = context
        .take_compiled_code()
        .ok_or_else(|| internal_error("compiled Compact native code unavailable"))?;
    let reach = abi::bounds(&code, module.isa().flags(), Some(&context.func))?;
    let metadata = ObjectBody {
        stack_bytes: reach.peak(0, code.buffer.call_sites().next().is_some())?,
        code_bytes: code.code_info().total_size,
    };
    Ok((context.func, code, metadata))
}

#[derive(Clone, Copy)]
pub(super) struct Definition {
    pub(super) id: FuncId,
    pub(super) code_bytes: u32,
}

pub(super) fn define_linked(
    module: &mut impl Link,
    mut output: Output<'_>,
    body: &JitBody,
    cancel: &CancellationToken,
    plan: &Plan,
    context: &mut Context,
    compilation: &Compilation,
) -> Result<Definition, BackendCompileError> {
    let _stage = observe::span("jit.define");
    let declared = plan.core;
    #[cfg(feature = "jit-call-controls")]
    let core_stage = declared.and_then(|_| timing::span("core"));
    module.clear_context(context);
    lower_context(
        module,
        &mut output,
        body,
        cancel,
        plan,
        context,
        compilation,
    )?;
    let signature = &context.func.signature;
    let id = if let Some(core) = declared {
        core.id
    } else {
        module
            .declare_anonymous_function(signature)
            .map_err(|e| internal_error(format!("declare Compact native body: {e}")))?
    };
    let part = if declared.is_some() {
        Part::Core
    } else {
        Part::Entry
    };
    let bytes = abi::emit(module, context, id, &mut output, part)?;
    let (id, code_bytes) = if let Some(core) = declared {
        #[cfg(feature = "jit-call-controls")]
        {
            drop(core_stage);
            timing::count("core_bytes", bytes as usize);
        }
        check_cancel(cancel)?;
        abi::adapter(module, body, core, bytes, &mut output, cancel, context)?
    } else {
        (id, bytes)
    };
    Ok(Definition { id, code_bytes })
}

fn lower_context(
    module: &mut impl Module,
    output: &mut Output<'_>,
    body: &JitBody,
    cancel: &CancellationToken,
    plan: &Plan,
    context: &mut Context,
    compilation: &Compilation,
) -> Result<(), BackendCompileError> {
    if body.param_count > body.slots.len() || body.ref_count > body.refs.len() {
        return Err(internal_error("Compact JIT parameters exceed slot count"));
    }
    let declared = plan.core;
    let target = module.target_config();
    let pointer = target.pointer_type();
    context.func.signature = match declared {
        Some(core) => module
            .declarations()
            .get_function_decl(core.id)
            .signature
            .clone(),
        None => abi::signature(module),
    };
    let direct_calls = DirectCalls::new(plan, module, &mut context.func, cancel)?;
    let mut frontend = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
    let prologue = builder.create_block();
    builder.append_block_params_for_function_params(prologue);
    builder.switch_to_block(prologue);
    let vmctx = builder.block_params(prologue)[0];
    let jit = output.maps().is_some();
    let group_out = body
        .group_result
        .is_some()
        .then(|| builder.block_params(prologue)[if declared.is_some() { 1 } else { 2 }]);
    let (ingress, out, framed) = if let Some(core) = declared {
        (
            Ingress::Core {
                block: prologue,
                receiver: core.handoff.receiver,
                environment: core.handoff.environment,
            },
            None,
            core.framed(),
        )
    } else {
        if jit {
            abi::record_entry(&mut builder, vmctx);
        }
        let params = builder.block_params(prologue);
        (Ingress::Bank(params[1]), Some(params[2]), true)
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

    let calls = CallLowering::new(&mut builder, body);
    let root_base = framed.then(|| builder.declare_var(pointer));
    let mut tail = false;
    let guards = jit && framed && body.ssa.may_guard;
    if jit && framed {
        for block in &body.blocks {
            check_cancel(cancel)?;
            tail |= block
                .instructions
                .iter()
                .any(|op| matches!(op, JitInstruction::Call(site) if site.self_tail));
        }
    }
    let zero = builder.ins().iconst(pointer, 0);
    let guard_floor = if guards {
        builder.ins().load(
            pointer,
            MemFlagsData::trusted(),
            vmctx,
            offset_of!(JitVmCtx, guard_len) as i32,
        )
    } else {
        zero
    };
    let tail_slot = tail.then(|| {
        let slot = call::stack_words(&mut builder, 1);
        let address = builder.ins().stack_addr(pointer, slot, 0);
        builder.ins().store(
            MemFlagsData::trusted().with_volatile(true),
            zero,
            address,
            0,
        );
        slot
    });
    let cancel_flag = plan.has_polls.then(|| {
        builder.ins().load(
            pointer,
            MemFlagsData::trusted().with_readonly(true),
            vmctx,
            offset_of!(JitVmCtx, cancel_flag) as i32,
        )
    });
    let mut lower = BodyLowering {
        header: None,
        attached: None,
        cancel_flag,
        guard_floor,
        guards,
        tail_slot,
        frame: Default::default(),
        output: match output {
            Output::Standalone => Output::Standalone,
            Output::Image(maps) => Output::Image(maps),
        },
        plan,
        cancel,
        flow: Flow::new(&mut builder, body, ingress, cancel)?,
        root_base,
        root_bindings: Vec::new(),
        sync_masks: Vec::new(),
        outgoing_refs: banks::root_window(body, pointer)?,
        private_outgoing: declared.is_some_and(|core| core.framed()) && body.outgoing_refs != 0,
        staged_end: 0,
        builder,
        overflow: body.overflow,
        vmctx,
        pointer,
        runtime,
        calls,
        site_signature: None,
        direct_calls,
        array_lengths: BTreeMap::new(),
        bodies: compilation.bodies,
        module,
        compilation,
        out,
        group_out,
        error,
    };
    lower.emit_body(body, ingress, cancel)?;
    let header = lower.header;
    lower.builder.finalize(target);
    check_cancel(cancel)?;
    if !plan.skip_egraph
        && module.isa().flags().opt_level() == OptLevel::None
        && (plan.installed || body.has_loop() || !body.ssa.working.scopes.is_empty())
    {
        #[cfg(feature = "jit-call-controls")]
        let _egraph = timing::nested("egraph");
        optimize_graph(context, module.isa())
            .map_err(|e| internal_error(format!("Cranelift e-graph: {e}")))?;
        check_cancel(cancel)?;
    }
    if let (Some(maps), Some(block)) = (output.maps(), header) {
        maps.mark_header(&mut context.func, block);
    }
    Ok(())
}

fn optimize_graph(context: &mut Context, isa: &dyn TargetIsa) -> CodegenResult<()> {
    // Follow Cranelift 0.139's e-graph preconditions before machine lowering.
    context.flowgraph();
    context.eliminate_unreachable_code(isa)?;
    context.remove_constant_phis(isa)?;
    context.func.dfg.resolve_all_aliases();
    context.egraph_pass(isa, &mut ControlPlane::default())
}

#[derive(Clone, Copy)]
enum Ingress {
    Bank(ir::Value),
    Core {
        block: ir::Block,
        receiver: bool,
        environment: Option<Environment>,
    },
}

struct BodyLowering<'a> {
    header: Option<ir::Block>,
    cancel_flag: Option<ir::Value>,
    output: Output<'a>,
    plan: &'a Plan,
    cancel: &'a CancellationToken,
    flow: Flow<'a>,
    builder: FunctionBuilder<'a>,
    overflow: OverflowPolicy,
    // Only the current physical frame may spend a successful literal attachment.
    attached: Option<Variable>,
    root_base: Option<Variable>,
    frame: roots::Frame,
    tail_slot: Option<ir::StackSlot>,
    guard_floor: ir::Value,
    guards: bool,
    root_bindings: Vec<Root>,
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
    array_lengths: BTreeMap<u32, Variable>,
    bodies: &'a [Option<JitBody>],
    module: &'a dyn Module,
    compilation: &'a Compilation<'a>,
    out: Option<ir::Value>,
    group_out: Option<ir::Value>,
    error: ir::Block,
}

impl<'a> BodyLowering<'a> {
    // Lowering has emitted all incoming edges of a local block. Seal
    // before reading variables so identical inputs need no temporary phi.
    // Source blocks can still receive loop, switch or restart edges.
    fn enter_local(&mut self, block: ir::Block) {
        self.builder.seal_block(block);
        self.builder.switch_to_block(block);
    }

    fn emit_body(
        &mut self,
        body: &JitBody,
        ingress: Ingress,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.enter_roots(body, &ingress)?;
        if let Some(owner) = body.ssa.literal_owner.filter(|_| self.plan.direct_heap) {
            let outer = self.header_word(self.vmctx, offset_of!(JitVmCtx, constant_owner));
            let table = self.header_word(self.vmctx, offset_of!(JitVmCtx, constants));
            let same = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::Equal, outer, owner as i64);
            let null = self.builder.ins().iconst(self.pointer, 0);
            let base = self.builder.ins().select(same, table, null);
            let var = self.builder.declare_var(self.pointer);
            self.builder.def_var(var, base);
            self.attached = Some(var);
        }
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
                    let bits =
                        self.builder.block_params(block)[1 + usize::from(self.group_out.is_some())];
                    abi::unpack_scalar(&mut self.builder, ty, bits)?
                }
                Ingress::Core { block, .. } => {
                    let params = self.builder.block_params(block);
                    let end = params.len();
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
        // Loop edges and self-tail restarts bypass the ingress loads.
        self.entry()?;
        for (index, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            if self.plan.folded_switches.contains(&index) {
                continue;
            }
            self.flow
                .enter(&mut self.builder, index, self.flow.blocks[index], cancel)?;
            self.staged_end = self.staged_limit(block.staged_entry)?;
            let outgoing = self.successor_limit(body, &block.terminator, cancel)?;
            self.instructions(&block.instructions, cancel)?;
            self.initialize_to(outgoing)?;
            self.terminator(index, &block.terminator, cancel)?;
            // One placement per function. Prefer the later header of
            // nested loops in projected order, without a loop-tree pass.
            if cfg!(target_arch = "x86_64")
                && block.terminator.is_latch()
                && let Some(target) = block.terminator.successors().next()
            {
                self.header = self.header.max(Some(self.flow.blocks[target]));
            }
        }
        self.enter_local(self.error);
        let status = self.builder.block_params(self.error)[0];
        // A relayed failure bypasses this block: only the innermost local
        // fault may transfer its restart flag to the invocation.
        if let Some(slot) = self.tail_slot {
            let address = self.builder.ins().stack_addr(self.pointer, slot, 0);
            let tail = self.builder.ins().load(
                self.pointer,
                MemFlagsData::trusted().with_volatile(true),
                address,
                0,
            );
            let tail = self.builder.ins().ireduce(types::I8, tail);
            self.builder.ins().store(
                MemFlagsData::trusted(),
                tail,
                self.vmctx,
                offset_of!(JitVmCtx, trap_tail_elided) as i32,
            );
        }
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

    // Preserve the innermost origin while each caller is still live. Do not
    // republish any references from the failing continuation.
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
            let failure = self
                .builder
                .ins()
                .bor_imm_u(failure, handoff::FAILURE as i64);
            self.builder.ins().return_(&[failure, origin]);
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
        for instruction in ops {
            check_cancel(cancel)?;
            self.instruction(instruction, cancel)?;
            // Both hit and miss use the same pre-operation prefix.
            if instruction.consumes_window() {
                self.staged_end = self.outgoing_refs.start;
            }
        }
        Ok(())
    }

    fn instruction(
        &mut self,
        instruction: &JitInstruction,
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
            JitInstruction::Hash { dst, src, kind } => numeric::hash(self, dst, src, kind)?,
            JitInstruction::Numeric {
                pc,
                op,
                dst,
                lhs,
                rhs,
                ..
            } => {
                numeric::emit(self, pc, op, dst, lhs, rhs)?;
            }
            JitInstruction::ProductArray {
                pc,
                receiver,
                index,
                ref layout,
                ref transfer,
            } => access::product(self, pc, receiver, index, layout, transfer)?,
            JitInstruction::Array {
                pc,
                receiver,
                index,
                storage,
                transfer,
            } => access::array(self, pc, receiver, index, storage, transfer)?,
            JitInstruction::Equal {
                pc,
                dst,
                left,
                right,
                text,
                invert,
            } => self.equal(pc, dst, [left, right], text, invert)?,
            JitInstruction::Literal { pc, dst, source } => self.literal(pc, dst, source)?,
            JitInstruction::StaticRoot { pc, slot, dst } => self.static_root(pc, slot, dst)?,
            JitInstruction::Enum { pc, dst, operation } => {
                enumeration::emit(self, pc, dst, operation, cancel)?
            }
            JitInstruction::Field {
                pc,
                receiver,
                layout,
                transfer,
                ..
            } => access::field(self, pc, receiver, layout, transfer)?,
            JitInstruction::ClearRoot { dst } => {
                let vacant = self.builder.ins().iconst(self.pointer, 0);
                self.store_root(dst, vacant)?;
            }
            JitInstruction::CopyRoot { dst, src } => self.copy_root(dst, src)?,
            JitInstruction::StageRoot { dst, src } => self.stage_copy(dst, src)?,
            JitInstruction::Call(site) => self.ordinary_call(site, cancel)?,

            JitInstruction::Dispatch(ref group) => self.dispatch(group, cancel)?,
            JitInstruction::Direct(ref site) => self.direct(site, cancel)?,
            JitInstruction::Probe { ref call, view } => self.probe(call, view, cancel)?,
            JitInstruction::FrameFits {
                pc,
                dst,
                check_captures,
            } => {
                let ready = match self.plan.prefix_route(pc) {
                    Some((_, _, Admission::Reserved)) => self.builder.ins().iconst(types::I8, 1),
                    Some((_, target, Admission::Check)) => self.child_fits(target.id)?,
                    None => self.current_permission(),
                };
                let ready = if check_captures {
                    let free = self.no_host_handles();
                    self.builder.ins().band(ready, free)
                } else {
                    ready
                };
                self.write(dst, ValueType::Bool, ready)?;
            }
            JitInstruction::ReleaseWindow => self.retire_staged()?,
            JitInstruction::Poll { pc } => {
                self.poll_call(pc)?;
            }

            JitInstruction::Allocate(ref plan) => self.allocate(plan)?,
            JitInstruction::BindArrayLength { root, length } => {
                self.bind_array_length(root, length)?
            }
            JitInstruction::Primitive {
                pc,
                ref kind,
                args,
                result,
            } => self.primitive(pc, kind, args, result)?,
            JitInstruction::Construct(site) => self.window_effect(site.pc as usize, site.args)?,
            JitInstruction::Concat { pc, args, .. } => self.window_effect(pc, args)?,
            JitInstruction::ArrayRepeat {
                pc,
                dst,
                value: JitSlot::Scalar(seed),
                count,
                storage,
                ..
            } if self.plan.may_reserve
                && !matches!(storage.logical(), ArrayKind::Ref | ArrayKind::Never) =>
            {
                self.repeat_scalar(pc, dst, storage.physical(), seed, count)?
            }
            JitInstruction::ArrayRepeat {
                pc,
                dst,
                value: JitSlot::Root(src),
                count,
                storage,
                requires_host_check,
            } if self.plan.may_reserve && storage.physical() == ArrayKind::Ref => {
                self.repeat_ref(pc, dst, src, count, requires_host_check)?
            }
            JitInstruction::ArrayRepeat {
                pc,
                dst,
                value,
                count,
                storage,
                ..
            } => {
                access::repeat(self, pc, dst, storage, value, count)?;
            }
            JitInstruction::Effect { pc, inputs, output } => {
                self.prepare_outgoing()?;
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
                if let Some(site) = Poll::edge(terminator).and_then(Poll::enabled) {
                    self.poll(site)?;
                }
                self.edge(from, target)?.jump(&mut self.builder);
            }
            ScalarTerminator::Branch { condition, yes, no } => {
                let (yes, no) = (self.edge(from, yes)?, self.edge(from, no)?);
                let condition = self.condition(condition)?;
                let (condition, yes, no) = self.plan.guards.branch(
                    from,
                    condition,
                    yes,
                    no,
                    |test, change| match change {
                        BranchChange::Constant(value) => {
                            self.builder.ins().iconst(types::I8, i64::from(value))
                        }
                        BranchChange::Invert => {
                            self.builder.ins().icmp_imm_u(IntCC::Equal, test, 0)
                        }
                    },
                );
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
                if let Some(site) = Poll::edge(terminator).and_then(Poll::enabled) {
                    let taken = Edge::plain(self.builder.create_block());
                    Edge::branch(&mut self.builder, again, &taken, &exit);
                    self.enter_local(taken.block);
                    self.poll(site)?;
                    back.jump(&mut self.builder);
                } else {
                    Edge::branch(&mut self.builder, again, &back, &exit);
                }
            }
            ScalarTerminator::Return { pc, value } => self.return_value(pc, value)?,
            ScalarTerminator::NativeFailure { pc, .. } if self.plan.installed => {
                if let Some(site) = Poll::edge(terminator).and_then(Poll::enabled) {
                    self.poll(site)?;
                }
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
        let mut source = from;
        let mut choices = cases;
        let mut miss = default;
        let mut low = u128::MAX;
        let mut high = 0;
        loop {
            for &(key, target) in choices {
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
                low = low.min(key);
                high = high.max(key);
                switch.set_entry(key, edges.target(self, source, target)?);
            }
            if !self.plan.folded_switches.contains(&miss) {
                break;
            }
            source = miss;
            let block = &self.flow.body.blocks[source];
            self.instructions(&block.instructions, cancel)?;
            let ScalarTerminator::Switch { cases, default, .. } = &block.terminator else {
                return Err(internal_error("invalid switch continuation"));
            };
            choices = cases;
            miss = *default;
        }
        let default = edges.target(self, source, miss)?;
        // Cranelift partitions at every hole. Give a dense chain one
        // contiguous range, adding at most one default entry per real case.
        let count = switch.entries().len() as u128;
        if source != from && count >= 4 && high - low < 2 * count && high - low < u32::MAX as u128 {
            for key in low..=high {
                check_cancel(cancel)?;
                if !switch.entries().contains_key(&key) {
                    switch.set_entry(key, default);
                }
            }
        }
        switch.emit(&mut self.builder, bits, default);
        edges.finish(self)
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
        numeric::step(self, pc, index, dst, step)?;
        let (ty, next) = self.read(dst)?;
        let limit = self.read_as(limit, ty)?;
        let condition = match predicate {
            LoopPredicate::Less => IntCC::SignedLessThan,
            LoopPredicate::NotEqual => IntCC::NotEqual,
        };
        Ok(self.builder.ins().icmp(condition, next, limit))
    }

    fn position(&mut self, pc: usize) -> Option<(&mut Maps, u32)> {
        let maps = self.output.maps()?;
        fn position(maps: &mut Maps, working: &WorkingSet, key: usize) -> u32 {
            let (body, caller) = match working.scope(key) {
                Some(scope) => (
                    scope.target as u32,
                    Some(position(maps, working, scope.call)),
                ),
                None => (maps.body, None),
            };
            maps.position(Position {
                body,
                word: WorkingSet::word(key) as u32,
                caller,
            })
        }
        let index = position(maps, &self.flow.body.ssa.working, pc);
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
            .status(WorkingSet::word(pc))
            .ok_or_else(|| internal_error("Compact word PC exceeds native status range"))?;
        let status = self.builder.ins().iconst(types::I32, i64::from(status));
        let working = &self.flow.body.ssa.working;
        if let Some(scope) = working.scope(pc) {
            let caller = working.physical(pc);
            let raw =
                JitTrapOrigin::encode(JitBody::runtime_origin(self.bodies, scope.target), caller)
                    .ok_or_else(|| internal_error("invalid inlined trap origin"))?;
            let origin = self.builder.ins().iconst(types::I64, raw as i64);
            self.return_failure(status, origin);
        } else {
            self.builder.ins().jump(self.error, &[status.into()]);
        }
        self.builder.set_srcloc(SourceLoc::default());
        Ok(())
    }

    // These bounds and selection permissions are fixed for the invocation.
    fn invariant_word(&mut self, offset: usize) -> ir::Value {
        self.builder.ins().load(
            self.pointer,
            MemFlagsData::trusted().with_readonly(true),
            self.vmctx,
            offset as i32,
        )
    }

    // Reload at the point of use. Stateful calls can relocate the banks.
    fn header_word(&mut self, base: ir::Value, offset: usize) -> ir::Value {
        self.builder
            .ins()
            .load(self.pointer, MemFlagsData::trusted(), base, offset as i32)
    }

    fn mark_call(&mut self, call: ir::Inst, site: Transition) {
        if let Some(maps) = self.output.maps() {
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
        if matches!(site, Transition::Call(_) | Transition::Effect(_)) {
            self.expose_frame();
            if self.guards {
                self.builder.ins().store(
                    MemFlagsData::trusted(),
                    self.guard_floor,
                    self.vmctx,
                    offset_of!(JitVmCtx, guard_floor) as i32,
                );
            }
        }
        let call = self.builder.ins().call_indirect(signature, target, args);
        self.mark_call(call, site);
        if let Transition::Call(pc) | Transition::Effect(pc) = site {
            self.runtime_safepoint(call, pc as usize);
        }
        self.builder.inst_results(call)[0]
    }

    fn invoke(
        &mut self,
        signature: ir::SigRef,
        target: ir::Value,
        args: &[ir::Value],
    ) -> ir::Value {
        let call = self.builder.ins().call_indirect(signature, target, args);
        if let Some(maps) = self.output.maps() {
            maps.helper(self.builder.func, call);
        }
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

    fn poll_call(&mut self, pc: usize) -> Result<(), BackendCompileError> {
        if let Some(site) = Poll::Call(pc).enabled() {
            self.poll(site)?;
        }
        Ok(())
    }

    fn poll(&mut self, site: PollSite) -> Result<(), BackendCompileError> {
        // CLIF 0.139 exposes only SC atomic loads. Keep the pointer in
        // the prologue and issue a single byte load at each dynamic site.
        let flag = self.cancel_flag.expect("enabled poll");
        let requested = self
            .builder
            .ins()
            .atomic_load(types::I8, MemFlagsData::trusted(), flag);
        let slow = self.miss_block();
        let resume = self.continuation();
        self.builder.ins().brif(requested, slow, &[], resume, &[]);
        self.enter_local(slow);
        let (PollSite::Instruction(pc) | PollSite::ForLoopBackEdge(pc)) = site;
        let working = &self.flow.body.ssa.working;

        let (site, mut encoded) = site
            .in_frame(working, self.bodies)
            .ok_or_else(|| internal_error("invalid inlined poll origin"))?;
        let mut nested = None;
        if self.out.is_none() {
            encoded |= PollSite::UNFRAMED;
            if let Some(scope) = working.scope(pc) {
                nested = Some(
                    JitTrapOrigin::encode(
                        JitBody::runtime_origin(self.bodies, scope.target),
                        working.physical(pc),
                    )
                    .ok_or_else(|| internal_error("invalid terminal poll origin"))?,
                );
            }
        }
        let signature = self.site_callback();
        let callback = self.header_word(self.vmctx, offset_of!(JitVmCtx, poll));
        let origin = match site {
            PollSite::Instruction(pc) => Transition::Poll(pc as u32),
            PollSite::ForLoopBackEdge(pc) => Transition::ForLoopBackEdge(pc as u32),
        };
        let encoded = self.builder.ins().iconst(self.pointer, encoded as i64);

        let status = self.transfer(origin, signature, callback, &[self.runtime, encoded]);
        if let Some(raw) = nested {
            let exit = self.miss_block();
            self.builder.ins().brif(status, exit, &[], resume, &[]);
            self.enter_local(exit);
            let origin = self.builder.ins().iconst(types::I64, raw as i64);
            self.return_failure(status, origin);
            self.enter_local(resume);
            return Ok(());
        }
        self.check_status(status);

        self.builder.ins().jump(resume, &[]);
        self.enter_local(resume);
        Ok(())
    }

    // A nested guard or callback cannot turn a cold fallback hot.
    // Create shared joins in the parent path before entering either arm.
    fn continuation(&mut self) -> ir::Block {
        let next = self.builder.create_block();
        if self
            .builder
            .current_block()
            .is_some_and(|b| self.builder.func.layout.is_cold(b))
        {
            self.builder.set_cold_block(next);
        }
        next
    }

    fn check_status(&mut self, status: ir::Value) {
        let failed =
            self.builder
                .ins()
                .icmp_imm_s(IntCC::NotEqual, status, i64::from(JIT_STATUS_OK));

        let next = self.continuation();
        self.builder
            .ins()
            .brif(failed, self.error, &[status.into()], next, &[]);
        self.enter_local(next);
    }

    // A successful poll preserves the activation. A stateful continuation
    // may have a different bank and new local results even on the cold edge.
    fn resume(&mut self, pc: usize, status: ir::Value) -> Result<(), BackendCompileError> {
        self.check_status(status);
        self.refresh_roots(pc)
    }

    fn mark_tail(&mut self) {
        if let Some(slot) = self.tail_slot {
            let address = self.builder.ins().stack_addr(self.pointer, slot, 0);
            let flags = MemFlagsData::trusted().with_volatile(true);
            let one = self.builder.ins().iconst(self.pointer, 1);
            self.builder.ins().store(flags, one, address, 0);
        }
    }

    fn release_guards(&mut self) {
        if !self.guards {
            return;
        }
        let length = self.header_word(self.vmctx, offset_of!(JitVmCtx, guard_len));
        let clean = self
            .builder
            .ins()
            .icmp(IntCC::Equal, length, self.guard_floor);
        let done = self.continuation();
        let release = self.miss_block();
        self.builder.ins().brif(clean, done, &[], release, &[]);
        self.enter_local(release);
        let target = self.header_word(self.vmctx, offset_of!(JitVmCtx, release_guards));
        let signature = abi::import_callback(
            self.module,
            &mut self.builder,
            [self.pointer; 2],
            types::I32,
        );
        let call =
            self.builder
                .ins()
                .call_indirect(signature, target, &[self.runtime, self.guard_floor]);
        if let Some(maps) = self.output.maps() {
            maps.helper(self.builder.func, call);
        }
        let status = self.builder.inst_results(call)[0];
        self.builder
            .ins()
            .brif(status, self.error, &[status.into()], done, &[]);
        self.enter_local(done);
    }

    fn return_value(&mut self, pc: usize, slot: JitSlot) -> Result<(), BackendCompileError> {
        self.flow.check_group(slot, self.flow.body.group_result)?;
        self.release_guards();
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
            let mut source = None;
            let bits = match slot {
                JitSlot::Empty | JitSlot::Group(_, None) => {
                    self.builder.ins().iconst(types::I64, 0)
                }
                JitSlot::Scalar(src) => self.read_bits(src)?,
                JitSlot::Root(src) | JitSlot::Group(_, Some(src)) => {
                    let home = self.flow.root(src)?;
                    source = Some(home);
                    self.load_root_at(home)?
                }
            };
            let code = self
                .builder
                .ins()
                .iconst(types::I64, handoff::success(pc, source) as i64);
            self.builder.ins().return_(&[code, bits]);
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
