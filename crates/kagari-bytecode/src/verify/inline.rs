//! Bounded substitution over admitted Compact functions, before slot relocation.
//! One summary is valid only inside the product that proved the original edges.
//! Consumers must still select the current image, preserve call polls,
//! and execute the untouched call on any uncommitted failure.

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::semantic_representation,
    ids::FunctionRef,
    inline::{Input, MAX_STEPS, Right, ScalarExpr, Step},
};

use super::{ClosureEntry, VerifiedCompactProgram, VerifyError, flow::VerifiedFlow};
use crate::{
    program::{CompactFunction, CompactProgram, ModuleRef, TypedConstant},
    word::{
        AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot,
        numeric::{RightOperand, scalar_operation},
    },
};

// Bound analysis per body independently of recursion or the number of paths
// through a fan-out graph. Repeated sweeps only consume smaller-depth proofs.
const MAX_DEPTH: u32 = 4;
const MAX_OPS: usize = 16;
const LANES: usize = 16;

/// A complete product-local body. Only the store form can write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineTarget {
    /// Nesting bounds compilation work and identifies hidden cancellation polls.
    Scalar { value: ScalarExpr, depth: u32 },
    /// Complete call-free scalar paths in false, true order. Only the
    /// selected path may run, including any checked arithmetic.
    Choice {
        condition: u16,
        arms: Box<[ScalarExpr; 2]>,
    },
    /// One checked scalar field store at entry followed by a unit return.
    /// Select the current target and admit the call before committing it.
    Store,
}

/// The next operation can reuse this scalar after successful execution
/// of the selected product's complete expression. Any other binding or
/// entry into the continuation must execute the original field read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldReuse {
    pub function: FunctionRef,
    /// Decoded ordinal of the direct call, including capture declarations.
    pub call: u32,
    /// Local scalar slot still holding the first read after the call.
    pub source: u16,
}

// A complete expression can trap or read, but cannot write or call out.
// Keep this product-local effect separate from native transfer requirements.
// Preserve the first result through scalar argument evaluation, without
// moving any of its checks. The call still owns only its immediate successor.
pub(super) fn field_reuses(
    flows: &[VerifiedFlow],
    decoded: &[Vec<DecodedInstruction>],
    targets: &[Option<InlineTarget>],
    cancel: &CancellationToken,
) -> Result<Vec<FieldReuse>, VerifyError> {
    let mut sites = Vec::new();
    for (id, flow) in flows.iter().enumerate() {
        let code = &decoded[id];
        for block in 0..flow.len() {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            let range = flow.operations(block);
            let mut prior = None;
            for (ordinal, pair) in range.clone().zip(code[range].windows(2)) {
                cancel.check().map_err(|_| VerifyError::Cancelled)?;
                let op = pair[0];
                if let Some((source, _)) = prior
                    && preserves_field_input(op, source)
                {
                    continue;
                }
                if op.opcode == Opcode::CallDirect
                    && let Some((source, field)) = prior
                    && let Operands::CallDirect {
                        target,
                        result: ResultSlot::Scalar(dst),
                        ..
                    } = op.operands
                    && matches!(targets[target as usize], Some(InlineTarget::Scalar { .. }))
                    && source != dst
                    && scalar_field(pair[1]).is_some_and(|(_, next)| next == field)
                {
                    sites.push(FieldReuse {
                        function: FunctionRef::new(id),
                        call: ordinal as u32,
                        source: source as u16,
                    });
                }
                prior = scalar_field(op);
            }
        }
    }
    Ok(sites)
}

// The receiver is a local reference. Outgoing staging cannot overwrite it
// or the earlier scalar. A checked scalar operation can only kill that
// scalar on its successful continuation. Any other effect ends the proof.
fn preserves_field_input(op: DecodedInstruction, source: u32) -> bool {
    let dst = match (op.opcode, op.operands) {
        (Opcode::MoveToOutRef | Opcode::MoveToOutScalar, _) => return true,
        (Opcode::MoveScalar, Operands::Ab { a, .. }) => a,
        (Opcode::LoadImmI, Operands::Imm { dst, .. }) => dst,
        (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { reg, .. }) => reg,
        _ => return scalar_operation(op).is_some_and(|numeric| numeric.dst != source),
    };
    dst != source
}

fn scalar_field(op: DecodedInstruction) -> Option<(u32, (u32, u32, AggregateMember))> {
    if op.opcode == Opcode::GetStructFieldScalar
        && let Operands::AggregateRead {
            receiver,
            dst,
            layout,
            member,
        } = op.operands
    {
        Some((dst, (receiver, layout, member)))
    } else {
        None
    }
}

impl VerifiedCompactProgram {
    /// Return the product-local body proved for this wire function.
    pub fn inline_target(&self, function: FunctionRef) -> Option<&InlineTarget> {
        self.inline_targets.get(function.index())?.as_ref()
    }
}

pub(super) fn derive(
    program: &CompactProgram,
    owners: &[ModuleRef],
    decoded: &[Vec<DecodedInstruction>],
    closures: &[Option<ClosureEntry>],
    flows: &[VerifiedFlow],
    cancel: &CancellationToken,
) -> Result<Vec<Option<InlineTarget>>, VerifyError> {
    // Each sweep visits at most the verified product size. Recursive
    // cycles without a complete expression never seed themselves.
    let functions = &program.functions;
    let mut known = vec![None; functions.len()];
    let mut path = Vec::new();
    for depth in 1..=MAX_DEPTH {
        let mut new_scalar = false;
        for (id, f) in functions.iter().enumerate() {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            if known[id].is_some()
                || f.is_async
                || (f.identity.generated.is_some() && closures[id].is_none())
                || decoded[id].len() > MAX_OPS
            {
                continue;
            }
            let constants = &program.modules[owners[id].index()].constants;
            let code = &decoded[id];
            if let Some(DecodedInstruction {
                operands: Operands::Branch { condition, .. },
                ..
            }) = code.first()
            {
                // A branch cannot seed a straight-line reduction. Its arms
                // never depend on another summary, so visit them only once.
                if depth == 1
                    && closures[id].is_none()
                    && f.refs.is_empty()
                    && f.max_out_refs == 0
                    && f.max_out_scalars == 0
                {
                    known[id] = choice(f, code, &flows[id], *condition, constants, &mut path);
                }
                continue;
            }
            if let Some(summary) =
                summarize(f, code, closures[id].as_ref(), &known, depth, constants)
            {
                // Only scalar expressions can seed another reduction.
                new_scalar |= matches!(summary, InlineTarget::Scalar { .. });
                known[id] = Some(summary);
            }
        }
        if !new_scalar {
            break;
        }
    }
    Ok(known)
}

// The verified successor order is fallthrough, target. Walk each arm
// independently through a shared tail to keep its reaching definitions
// and checked step order. Reuse one bounded buffer across the product.
fn choice(
    f: &CompactFunction,
    code: &[DecodedInstruction],
    flow: &VerifiedFlow,
    condition: u32,
    constants: &[TypedConstant],
    path: &mut Vec<DecodedInstruction>,
) -> Option<InlineTarget> {
    let &[fallthrough, target] = flow.successors(0) else {
        return None;
    };
    let [no, yes] = match code[0].opcode {
        Opcode::JumpIfTrue | Opcode::JumpIfTrueLong => [fallthrough, target],
        Opcode::JumpIfFalse | Opcode::JumpIfFalseLong => [target, fallthrough],
        _ => return None,
    };
    let mut arm = |entry: u32| {
        path.clear();
        path.reserve(MAX_OPS);
        let mut block = entry as usize;
        loop {
            let ops = &code[flow.operations(block)];
            let last = ops.last()?.opcode;
            let jump = matches!(last, Opcode::Jump | Opcode::JumpLong);
            path.extend_from_slice(&ops[..ops.len() - usize::from(jump)]);
            match flow.successors(block) {
                [] if last == Opcode::ReturnScalar => break,
                &[next] if next as usize > block => block = next as usize,
                _ => return None,
            }
        }
        // No callee facts means even a zero-argument call with an implicit
        // poll fails the proof. No reference slots can supply a field read.
        let InlineTarget::Scalar { value, .. } = summarize(f, path, None, &[], 1, constants)?
        else {
            return None;
        };
        Some(value)
    };
    Some(InlineTarget::Choice {
        condition: u16::try_from(condition).ok()?,
        arms: Box::new([arm(no)?, arm(yes)?]),
    })
}

fn summarize(
    f: &CompactFunction,
    code: &[DecodedInstruction],
    closure: Option<&ClosureEntry>,
    known: &[Option<InlineTarget>],
    limit: u32,
    constants: &[TypedConstant],
) -> Option<InlineTarget> {
    // Definite initialization makes both store operands parameters.
    // Unit substitution has no capture prefix or nested calls.
    if closure.is_none()
        && let [store, ret] = code
        && store.opcode == Opcode::SetStructFieldScalar
        && ret.opcode == Opcode::ReturnUnit
    {
        return Some(InlineTarget::Store);
    }
    // Capture declarations are a parameter prefix, never operations.
    let entry = closure.map_or(0, ClosureEntry::entry_pc);
    let start = code.partition_point(|op| op.start_pc < entry);
    let (ret, steps) = code[start..].split_last()?;
    let (Opcode::ReturnScalar, Operands::A { a: result }) = (ret.opcode, ret.operands) else {
        return None;
    };
    let locals = f.scalars.len();
    let extent = locals + usize::from(f.max_out_scalars);
    if extent > LANES || f.signature.params.len() > LANES {
        return None;
    }
    let mut slots = [None; LANES];
    let (user_refs, user_scalars) = f.param_counts();
    let (hidden_refs, hidden_scalars) = closure.map_or((0, 0), ClosureEntry::capture_counts);
    let refs = user_refs + hidden_refs;
    let scalars = user_scalars + hidden_scalars;
    for (i, slot) in slots[..scalars].iter_mut().enumerate() {
        *slot = Some(Value::Scalar(Input::Param(i as u16)));
    }
    let mut depth = 1;
    let mut sequence = Vec::new();
    let mut field = None;
    for (ordinal, &step) in steps.iter().enumerate() {
        let (dst, value) = match (step.opcode, step.operands) {
            (Opcode::MoveScalar | Opcode::MoveToOutScalar, Operands::Ab { a, b }) => {
                (a, slots[b as usize]?)
            }
            (Opcode::LoadImmI, Operands::Imm { dst, imm }) => {
                let ty = semantic_representation(f.scalars[dst as usize].semantic_type());
                let bits = i64::from(imm) as u64;
                (dst, append(&mut sequence, Step::Constant { ty, bits })?)
            }
            (Opcode::LoadConst | Opcode::LoadConstWide, Operands::Index { reg, index }) => {
                let bits = constants.get(index as usize)?.scalar_bits()?;
                let ty = semantic_representation(f.scalars[reg as usize].semantic_type());
                (reg, append(&mut sequence, Step::Constant { ty, bits })?)
            }
            (Opcode::GetStructFieldScalar, Operands::AggregateRead { receiver, dst, .. })
                if (receiver as usize) < refs && field.is_none() && sequence.is_empty() =>
            {
                field = Some(ordinal as u16);
                (dst, Value::Field)
            }
            (
                Opcode::CallDirect,
                Operands::CallDirect {
                    target,
                    scalar_base,
                    result: ResultSlot::Scalar(dst),
                    ..
                },
            ) => {
                let InlineTarget::Scalar {
                    value,
                    depth: nested,
                } = known.get(target as usize)?.as_ref()?
                else {
                    return None;
                };
                if *nested >= limit {
                    return None;
                }
                depth = depth.max(*nested + 1);
                // Empty windows use zero on the wire and start after locals at entry.
                let base = scalar_base.max(locals as u32);
                let args = slots.get(base as usize..)?;
                let value = substitute(&mut sequence, value, args)?;
                slots[locals..].fill(None);
                (dst, value)
            }
            _ => {
                let numeric = scalar_operation(step)?;
                let lhs = slots[numeric.lhs as usize]?.input()?;
                let rhs = match numeric.rhs {
                    Some(RightOperand::Slot(i)) => Some(Right::Input(slots[i as usize]?.input()?)),
                    Some(RightOperand::Immediate(n)) => Some(Right::Immediate(n)),
                    None => None,
                };
                let step = Step::Numeric {
                    op: numeric.op,
                    lhs,
                    rhs,
                };
                (numeric.dst, append(&mut sequence, step)?)
            }
        };
        slots[dst as usize] = Some(value);
    }

    let value = match (slots[result as usize]?, field, sequence.as_slice()) {
        (Value::Field, Some(ordinal), []) => ScalarExpr::Field { ordinal },
        (Value::Scalar(Input::Param(i)), None, []) => ScalarExpr::Param(i),
        (Value::Scalar(Input::Step(0)), None, [step]) => ScalarExpr::Single(*step),
        (Value::Scalar(result), None, _) => ScalarExpr::Compute {
            steps: sequence.into(),
            result,
        },
        _ => return None,
    };
    Some(InlineTarget::Scalar { value, depth })
}

#[derive(Clone, Copy)]
enum Value {
    Scalar(Input),
    Field,
}

impl Value {
    fn input(self) -> Option<Input> {
        match self {
            Self::Scalar(input) => Some(input),
            Self::Field => None,
        }
    }
}

fn append(steps: &mut Vec<Step>, step: Step) -> Option<Value> {
    if steps.len() == MAX_STEPS {
        return None;
    }
    let output = Input::Step(steps.len() as u8);
    steps.push(step);
    Some(Value::Scalar(output))
}

/// Append every child step once in source order. Repeated references share
/// its result and overwritten results still participate in fault order.
fn substitute(steps: &mut Vec<Step>, child: &ScalarExpr, args: &[Option<Value>]) -> Option<Value> {
    let arg = |n: u16| args.get(usize::from(n)).copied().flatten();
    if let ScalarExpr::Param(i) = child {
        return arg(*i);
    }
    let (operations, result) = child.computation()?;
    let base = steps.len();
    if base + operations.len() > MAX_STEPS {
        return None;
    }
    let resolve = |input| match input {
        Input::Param(i) => arg(i)?.input(),
        Input::Step(i) => Some(Input::Step(base as u8 + i)),
    };
    for &step in operations.iter() {
        steps.push(match step {
            Step::Constant { .. } => step,
            Step::Numeric { op, lhs, rhs } => Step::Numeric {
                op,
                lhs: resolve(lhs)?,
                rhs: match rhs {
                    Some(Right::Input(i)) => Some(Right::Input(resolve(i)?)),
                    immediate => immediate,
                },
            },
        });
    }
    Some(Value::Scalar(resolve(result)?))
}
