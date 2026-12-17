//! Bound a scalar recurrence once at its ordinary entry. The private
//! implementation cannot trap, call Runtime, or expose a pending frame.
use super::{BodyLowering, call, numeric};
use crate::{
    internal_error,
    jit::compact::{
        abi, check_cancel,
        origins::Output,
        plan::{Call, MAX_LEVELS, Plan},
    },
};
use cranelift_codegen::{
    ir::{
        self, AbiParam, InstBuilder, MemFlagsData, Value,
        condcodes::IntCC,
        types::{I32, I64},
    },
    settings::OptLevel,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::Module;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::guards::interval::Interval, diagnostic::BackendCompileError, object::ObjectBody,
};
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::ValueType},
    jit::{
        BlockParams, COUNT_PRIVATE_ENTRIES, Home, JitBlock, JitBody, JitCapacity,
        JitInstruction as Op, JitSlot, JitVmCtx, JumpKind, ScalarCondition, ScalarOperand as Arg,
        ScalarTerminator as End, origins::Part,
    },
    numeric_exec::payload::operation::ScalarOperation,
};
use kagari_types::{arithmetic::IntegerBinaryOp, scalar::IntegerType};
use std::mem::offset_of;

const RECURSION_BUDGET: usize = 128;

// Compile-time storage for the scalar recurrence proof.
const SCALAR_DEFS: usize = 32;

struct Tree<'a> {
    cut: i32,
    leaf: Option<i32>,
    ops: &'a [Op],
    operands: &'a [u32],
    slot: u32,
    children: usize,
}

struct Admission {
    cut: i32,
    span: u32,
    levels: usize,
    pc: usize,
    slot: u32,
}

// A shared return can name a parameter rather than the value supplied
// by either arm. Follow just the edge traversed by this straight-line arm.
fn incoming(body: &JitBody, from: usize, to: usize, id: u32) -> u32 {
    body.blocks[to]
        .parameters
        .get(&body.ssa.joins)
        .and_then(|join| join.inputs(from as u32))
        .and_then(|mut inputs| inputs.find(|&(parameter, _)| parameter == id))
        .map_or(id, |(_, value)| value)
}

fn arm(body: &JitBody, index: usize) -> Option<(&[Op], u32, usize)> {
    let block = body.blocks.get(index)?;
    let (end, target) = match block.terminator {
        End::Jump {
            target,
            kind: JumpKind::Forward | JumpKind::Fallthrough,
        } => {
            let suffix = body.blocks.get(target)?;
            suffix
                .instructions
                .is_empty()
                .then_some((suffix, Some(target)))?
        }
        _ => (block, None),
    };
    let End::Return {
        pc,
        value: JitSlot::Scalar(mut slot),
    } = end.terminator
    else {
        return None;
    };
    if let Some(target) = target {
        slot = incoming(body, index, target, slot);
    }
    Some((&block.instructions, incoming(body, 0, index, slot), pc))
}

// Normalize the signed predicate to (exclusive cutoff, below, at or above).
// The worker replaces the whole entry. Even an unused operation must be
// safe to skip. An entry join could select a different value on a restart.
fn cutoff(entry: &JitBlock) -> Option<(i32, usize, usize)> {
    let End::Branch {
        condition: ScalarCondition::LessI32 { lhs, rhs },
        yes,
        no,
    } = entry.terminator
    else {
        return None;
    };
    if entry.parameters != BlockParams::default() {
        return None;
    }
    let mut operands = [Arg::Slot(lhs), rhs];
    for op in entry.instructions.iter().rev() {
        let (dst, source) = match *op {
            Op::Constant { dst, bits } => (dst, Arg::Immediate(i32::try_from(bits as i64).ok()?)),
            Op::Copy { dst, src } => (dst, Arg::Slot(src)),
            _ => return None,
        };
        for operand in &mut operands {
            if *operand == Arg::Slot(dst) {
                *operand = source;
            }
        }
    }
    match operands {
        [Arg::Slot(0), Arg::Immediate(k)] => Some((k, yes, no)),
        [Arg::Immediate(k), Arg::Slot(0)] => Some((k.checked_add(1)?, no, yes)),
        _ => None,
    }
}

fn prove<'a>(body: &'a JitBody, plan: &Plan) -> Option<(Tree<'a>, Admission)> {
    let owner = plan.core?.id;
    if EXECUTION_CANCELLATION
        || body.param_count != 1
        || !body.refs.is_empty()
        || body.outgoing_refs != 0
        || body.ssa.homes.len() > SCALAR_DEFS
        || body.blocks.len() > 4
        || body
            .ssa
            .homes
            .iter()
            .any(|&home| !matches!(home, Home::Scalar(slot) if body.slots.get(usize::from(slot)) == Some(&ValueType::I32)))
    {
        return None;
    }
    let (cut, below, branch) = cutoff(body.blocks.first()?)?;
    let (base, result, _) = arm(body, below)?;
    let leaf = match base {
        [] if result == 0 => None,
        [Op::Copy { src: 0, dst }] if *dst == result => None,
        [Op::Constant { bits, dst }] if *dst == result => Some(*bits as i32),
        _ => return None,
    };
    let (ops, slot, pc) = arm(body, branch)?;
    // Only the predicate, live leaf constants and branch operations emit instructions.
    let mut cost = 1 + usize::from(leaf.is_some()) + ops.len();
    if cost > RECURSION_BUDGET {
        return None;
    }
    let mut children = 0;
    for op in ops {
        let Op::Direct(site) = op else {
            continue;
        };
        let Call::Machine(target, ..) = plan.route(site)? else {
            return None;
        };
        if target.id != owner
            || site.args.roots != 0
            || site.args.scalars.count != 1
            || site.captures.is_some()
        {
            return None;
        }
        children += 1;
    }
    if children == 0 {
        return None;
    }
    // Charge the root and all siblings through at most MAX_LEVELS descents.
    let mut budget = RECURSION_BUDGET;
    let mut levels = 0;
    while levels <= MAX_LEVELS && cost <= budget {
        levels += 1;
        budget -= cost;
        cost = cost.checked_mul(children)?;
    }
    // Each worker expands at least one level of child calls.
    if levels < 2 {
        return None;
    }
    let tree = Tree {
        cut,
        leaf,
        ops,
        operands: &body.ssa.operands,
        slot,
        children,
    };
    let span = tree.span();
    if span < 2 {
        return None;
    }
    let admission = Admission {
        cut,
        span,
        levels,
        pc,
        slot,
    };
    Some((tree, admission))
}

enum Step<T> {
    Constant(i32),
    Binary(IntegerBinaryOp, T, T),
    Child(T),
}

// The worker carries only its i32 value in ordinary builds. A diagnostic
// image threads one extra word through calls, returns and branch joins.
fn worker_values<T: From<Value>, R>(
    value: Value,
    count: Option<Value>,
    emit: impl FnOnce(&[T]) -> R,
) -> R {
    match count {
        None => emit(&[value.into()]),
        Some(count) => emit(&[value.into(), count.into()]),
    }
}

fn call_worker(
    b: &mut FunctionBuilder<'_>,
    target: ir::FuncRef,
    arg: Value,
    count: &mut Option<Value>,
) -> Value {
    let call = worker_values(arg, *count, |args| b.ins().call(target, args));
    let results = b.inst_results(call);
    *count = results.get(1).copied();
    results[0]
}

impl Tree<'_> {
    // Both proof and emission consume exactly these definitions in order.
    fn fold<T: Copy>(&self, input: T, mut apply: impl FnMut(Step<T>) -> Option<T>) -> Option<T> {
        let mut values = [None; SCALAR_DEFS];
        values[0] = Some(input);
        for op in self.ops {
            let get = |s: u32| *values.get(s as usize)?;
            let mut read = |arg| match arg {
                Arg::Slot(s) => get(s),
                Arg::Immediate(n) => apply(Step::Constant(n)),
            };
            let (dst, value) = match *op {
                Op::Copy { dst, src } => (dst, get(src)?),
                Op::Constant { dst, bits } => (dst, apply(Step::Constant(bits as i32))?),
                Op::Numeric {
                    op:
                        ScalarOperation::Integer {
                            domain: IntegerType::I32,
                            op,
                        },
                    dst,
                    lhs,
                    rhs: Some(rhs),
                    ..
                } => {
                    let (x, y) = (read(lhs)?, read(rhs)?);
                    (dst, apply(Step::Binary(op, x, y))?)
                }
                Op::Direct(ref site) => match site.result {
                    JitSlot::Scalar(dst) => {
                        let src = *self.operands.get(site.args.scalars.first as usize)?;
                        (dst, apply(Step::Child(get(src)?))?)
                    }
                    _ => return None,
                },
                _ => return None,
            };
            *values.get_mut(dst as usize)? = Some(value);
        }
        *values.get(self.slot as usize)?
    }

    // At height h every call must reach a leaf or the prefix proved at
    // height h-1. A fixed scan limit bounds compiler work even at a fixpoint.
    fn span(&self) -> u32 {
        let lo = i128::from(self.cut);
        let constant = |n| Interval::exact(i128::from(n));
        let mut prior: Option<Interval> = None;
        for i in 0..i32::BITS {
            let hi = lo + i128::from(i);
            if hi > i128::from(i32::MAX) {
                return i;
            }
            let result = self.fold(Interval { lo, hi }, |step| match step {
                Step::Constant(n) => Some(constant(n)),
                Step::Binary(op, x, y) => x
                    .arithmetic(op, y)
                    .filter(|s| s.inside(Interval::domain(IntegerType::I32))),
                Step::Child(arg) if arg.hi >= hi => None,
                Step::Child(arg) => {
                    let value = if arg.lo < lo {
                        let leaf = self.leaf.map(constant).unwrap_or(Interval {
                            lo: arg.lo,
                            hi: arg.hi.min(lo - 1),
                        });
                        if arg.hi >= lo {
                            leaf.union(prior?)
                        } else {
                            leaf
                        }
                    } else {
                        prior?
                    };
                    Some(value)
                }
            });
            let Some(value) = result else {
                return i;
            };
            prior = Some(prior.map_or(value, |p| p.union(value)));
        }
        i32::BITS
    }

    fn emit(
        &self,
        b: &mut FunctionBuilder<'_>,
        target: ir::FuncRef,
        levels: usize,
        arg: Value,
        count: &mut Option<Value>,
    ) -> Option<Value> {
        if levels == 0 {
            return Some(call_worker(b, target, arg, count));
        }
        let branch = b.create_block();
        let done = b.create_block();
        let result = b.append_block_param(done, I32);
        let entries = count.map(|_| b.append_block_param(done, I64));
        let value = self
            .leaf
            .map(|n| b.ins().iconst(I32, i64::from(n)))
            .unwrap_or(arg);
        let leaf = b
            .ins()
            .icmp_imm_s(IntCC::SignedLessThan, arg, i64::from(self.cut));
        worker_values(value, *count, |args| {
            b.ins().brif(leaf, done, args, branch, &[])
        });
        b.switch_to_block(branch);
        let value = self.fold(arg, |step| match step {
            Step::Constant(n) => Some(b.ins().iconst(I32, i64::from(n))),
            Step::Binary(op, x, y) => Some(numeric::plain(b, op, x, y)),
            Step::Child(x) => self.emit(b, target, levels - 1, x, count),
        })?;
        // Every direct child in this straight-line arm has returned. Only
        // the bottom expansion level emits physical child calls.
        if levels == 1 {
            *count = count.map(|n| b.ins().iadd_imm_u(n, self.children as i64));
        }
        worker_values(value, *count, |args| b.ins().jump(done, args));
        b.switch_to_block(done);
        *count = entries;
        Some(result)
    }
}

pub(super) struct Kernel {
    admission: Admission,
    target: ir::FuncRef,
    bounds: ObjectBody,
}

impl Kernel {
    pub(super) fn prepare(
        module: &mut impl Module,
        caller: &mut ir::Function,
        body: &JitBody,
        plan: &Plan,
        output: &mut Output<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, BackendCompileError> {
        check_cancel(cancel)?;
        let Some((tree, admission)) = prove(body, plan) else {
            return Ok(None);
        };
        check_cancel(cancel)?;
        let mut ctx = module.make_context();
        let sig = &mut ctx.func.signature;
        sig.params.push(AbiParam::new(I32));
        if COUNT_PRIVATE_ENTRIES {
            sig.params.push(AbiParam::new(I64));
        }
        sig.returns.extend_from_slice(&sig.params);
        let id = module
            .declare_anonymous_function(sig)
            .map_err(|e| internal_error(e.to_string()))?;
        let target = module.declare_func_in_func(id, &mut ctx.func);
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let arg = b.block_params(entry)[0];
        let mut count = b.block_params(entry).get(1).copied();
        let value = tree
            .emit(&mut b, target, admission.levels, arg, &mut count)
            .ok_or_else(|| internal_error("inconsistent recursive interval proof"))?;
        worker_values(value, count, |results| b.ins().return_(results));
        b.seal_all_blocks();
        b.finalize(module.target_config());
        check_cancel(cancel)?;
        if module.isa().flags().opt_level() == OptLevel::None {
            super::optimize_graph(&mut ctx, module.isa())
                .map_err(|e| internal_error(format!("optimize recursive computation: {e}")))?;
            check_cancel(cancel)?;
        }
        let bounds = abi::emit(module, ctx, id, output, Part::Worker)?;
        check_cancel(cancel)?;
        let target = module.declare_func_in_func(id, caller);
        Ok(Some(Self {
            admission,
            target,
            bounds,
        }))
    }

    pub(super) fn include(self, core: &mut ObjectBody) -> Result<(), BackendCompileError> {
        core.stack_bytes = core.stack_bytes.max(self.bounds.stack_bytes);
        core.code_bytes = core
            .code_bytes
            .checked_add(self.bounds.code_bytes)
            .ok_or_else(|| internal_error("recursive computation text bound overflow"))?;
        Ok(())
    }
}

impl BodyLowering<'_> {
    pub(super) fn enter_tree(&mut self, kernel: &Kernel) -> Result<(), BackendCompileError> {
        let arg = self.read_as(0, ValueType::I32)?;
        let proof = &kernel.admission;
        let b = &mut self.builder;
        let fast = b.create_block();
        let ordinary = b.create_block();
        // Full-width difference, unsigned comparison. A rejected rank
        // ignores the unused demand even if its packed computation wrapped.
        let rank = b.ins().sextend(I64, arg);
        let offset = b.ins().iadd_imm_s(rank, -i64::from(proof.cut));
        let covered = b
            .ins()
            .icmp_imm_u(IntCC::UnsignedLessThan, offset, i64::from(proof.span));
        // At height h (offset + 1), one worker plus at most floor(h / levels)
        // descendants coexist. Siblings reuse space. No worker can publish.
        let height = b.ins().iadd_imm_u(offset, 1);
        let nested = b.ins().udiv_imm_u(height, proof.levels as i64);
        let frames = b.ins().iadd_imm_u(nested, 1);
        let unit = JitCapacity::demand(0, 1, [0, 0]).expect("one machine frame");
        let demand = b.ins().imul_imm_u(frames, unit as i64);
        let balance = b.ins().isub(self.calls.credit()?, demand);
        let fits = call::fits(b, balance);
        let ready = b.ins().band(covered, fits);
        b.ins().brif(ready, fast, &[], ordinary, &[]);

        b.switch_to_block(fast);
        let counter = offset_of!(JitVmCtx, direct_entries) as i32;
        let flags = MemFlagsData::trusted();
        // The current script body is already counted. Only a self call
        // inside this implementation starts another physical script entry.
        let mut count =
            COUNT_PRIVATE_ENTRIES.then(|| b.ins().load(I64, flags, self.vmctx, counter));
        let value = call_worker(b, kernel.target, arg, &mut count);
        if let Some(total) = count {
            b.ins().store(flags, total, self.vmctx, counter);
        }
        self.write(proof.slot, ValueType::I32, value)?;
        self.return_value(proof.pc, JitSlot::Scalar(proof.slot))?;
        self.builder.switch_to_block(ordinary);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inverted_cutoff_requires_one_representable_successor() {
        let constant = |n: i32| Op::Constant {
            dst: 1,
            bits: i64::from(n) as u64,
        };
        let mut entry = JitBlock {
            parameters: BlockParams::default(),
            staged_entry: 0,
            instructions: vec![constant(i32::MIN), Op::Copy { dst: 2, src: 1 }],
            terminator: End::Branch {
                condition: ScalarCondition::LessI32 {
                    lhs: 2,
                    rhs: Arg::Slot(0),
                },
                yes: 1,
                no: 2,
            },
        };
        assert_eq!(cutoff(&entry), Some((i32::MIN + 1, 2, 1)));
        entry.instructions[0] = constant(i32::MAX);
        assert_eq!(cutoff(&entry), None);

        // A restart can supply a different definition from the ABI input.
        let mut joins = Vec::new();
        entry
            .parameters
            .push(&mut joins, &[1, BlockParams::ENTRY], 1, [3, 0]);
        entry.instructions.remove(0);
        assert_eq!(cutoff(&entry), None);
    }
}
