//! Bounded substitution over admitted Compact functions, before slot relocation.
//! One summary is valid only inside the product that proved the original edges.
//! Consumers must still select the current image, admit every logical call,
//! and execute the untouched call on any uncommitted failure.

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::representation::semantic_representation,
    ids::FunctionRef,
    inline::{Input, MAX_STEPS, Right, ScalarExpr, Step},
};

use super::{ClosureEntry, VerifiedCompactProgram, VerifyError};
use crate::{
    program::{CompactFunction, CompactProgram, ModuleRef, TypedConstant},
    word::{
        DecodedInstruction, Opcode, Operands, ResultSlot,
        numeric::{RightOperand, scalar_operation},
    },
};

// Bound analysis per body independently of recursion or the number of paths
// through a fan-out graph. Repeated sweeps only consume smaller-depth proofs.
const MAX_DEPTH: u32 = 4;
const MAX_OPS: usize = 16;
const LANES: usize = 16;

/// Logical stack demand includes the selected callee and all nested calls.
/// Bank end offsets are relative to each of the two callee bases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineTarget {
    pub value: ScalarExpr,
    pub depth: u32,
    pub ends: [u32; 2],
}

/// Exactly one checked scalar store followed by an unconditional unit
/// return. Definite initialization forces both inputs to be parameters.
/// Consumers must admit the complete call before committing the write.
pub fn terminal_store(code: &[DecodedInstruction]) -> bool {
    matches!(code, [store, ret] if store.opcode == Opcode::SetStructFieldScalar
        && ret.opcode == Opcode::ReturnUnit)
}

impl VerifiedCompactProgram {
    /// Return the product-local expression proved for this wire function.
    pub fn inline_target(&self, function: FunctionRef) -> Option<&InlineTarget> {
        self.inline_targets.get(function.index())?.as_ref()
    }
}

pub(super) fn derive(
    program: &CompactProgram,
    owners: &[ModuleRef],
    decoded: &[Vec<DecodedInstruction>],
    closures: &[Option<ClosureEntry>],
    cancel: &CancellationToken,
) -> Result<Vec<Option<InlineTarget>>, VerifyError> {
    // Each sweep visits at most the verified product size. Recursive
    // cycles without a complete expression never seed themselves.
    let functions = &program.functions;
    let mut known = vec![None; functions.len()];
    for depth in 1..=MAX_DEPTH {
        let mut changed = false;
        for (id, f) in functions.iter().enumerate() {
            cancel.check().map_err(|_| VerifyError::Cancelled)?;
            if known[id].is_some()
                || f.is_async
                || (f.identity.generated.is_some() && closures[id].is_none())
                || decoded[id].len() > MAX_OPS
            {
                continue;
            }
            if let Some(summary) = summarize(
                f,
                &decoded[id],
                closures[id].as_ref(),
                &known,
                depth,
                &program.modules[owners[id].index()].constants,
            ) {
                known[id] = Some(summary);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    Ok(known)
}

fn summarize(
    f: &CompactFunction,
    code: &[DecodedInstruction],
    closure: Option<&ClosureEntry>,
    known: &[Option<InlineTarget>],
    limit: u32,
    constants: &[TypedConstant],
) -> Option<InlineTarget> {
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
    let mut ends = [
        (f.refs.len() + usize::from(f.max_out_refs)) as u32,
        extent as u32,
    ];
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
                let child = known[target as usize].as_ref()?;
                if child.depth >= limit || child.ends[0] != 0 {
                    return None;
                }
                depth = depth.max(child.depth + 1);
                // Empty windows use zero on the wire and start after locals at entry.
                let base = scalar_base.max(locals as u32);
                ends[1] = ends[1].max(base.checked_add(child.ends[1])?);
                let args = slots.get(base as usize..)?;
                let value = substitute(&mut sequence, &child.value, args)?;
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
    Some(InlineTarget { value, depth, ends })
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
