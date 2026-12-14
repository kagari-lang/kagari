//! Bounded substitution over admitted Compact functions, before slot relocation.
//! One summary is valid only inside the product that proved the original edges.
//! Consumers must still select the current image, admit every logical call,
//! and execute the untouched call on any uncommitted failure.

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    ids::FunctionRef,
    inline::{Arithmetic, Input, ScalarExpr},
};

use super::{ClosureEntry, VerifiedCompactProgram, VerifyError};
use crate::{
    program::CompactFunction,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};

// Bound analysis per body independently of recursion or the number of paths
// through a fan-out graph. Repeated sweeps only consume smaller-depth proofs.
const MAX_DEPTH: u32 = 4;
const MAX_OPS: usize = 16;
const LANES: usize = 16;

/// Logical stack demand includes the selected callee and all nested calls.
/// Bank end offsets are relative to each of the two callee bases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineTarget {
    pub value: ScalarExpr,
    pub depth: u32,
    pub ends: [u32; 2],
}

impl VerifiedCompactProgram {
    /// Return the product-local expression proved for this wire function.
    pub fn inline_target(&self, function: FunctionRef) -> Option<InlineTarget> {
        self.inline_targets.get(function.index()).copied().flatten()
    }
}

pub(super) fn derive(
    functions: &[CompactFunction],
    decoded: &[Vec<DecodedInstruction>],
    closures: &[Option<ClosureEntry>],
    cancel: &CancellationToken,
) -> Result<Vec<Option<InlineTarget>>, VerifyError> {
    // Each sweep visits at most the verified product size. Recursive
    // cycles without a complete expression never seed themselves.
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
            if let Some(summary) = summarize(f, &decoded[id], closures[id].as_ref(), &known, depth)
            {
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
        *slot = Some(ScalarExpr::Param(i as u16));
    }
    let mut ends = [
        (f.refs.len() + usize::from(f.max_out_refs)) as u32,
        extent as u32,
    ];
    let mut depth = 1;
    let mut checks = 0;
    for (ordinal, step) in steps.iter().enumerate() {
        let (dst, value) = match (step.opcode, step.operands) {
            (Opcode::MoveScalar | Opcode::MoveToOutScalar, Operands::Ab { a, b }) => {
                (a, slots[b as usize]?)
            }
            (Opcode::LoadImmI, Operands::Imm { dst, imm }) => (dst, ScalarExpr::Immediate(imm)),
            (op @ (Opcode::AddI32 | Opcode::SubI32), Operands::Abc { a, b, c }) => {
                checks += 1;
                (
                    a,
                    ScalarExpr::Binary {
                        op: if op == Opcode::AddI32 {
                            Arithmetic::AddI32
                        } else {
                            Arithmetic::SubI32
                        },
                        lhs: slots[b as usize]?.parameter()?,
                        rhs: slots[c as usize]?.input()?,
                    },
                )
            }
            (op @ (Opcode::AddI32Imm | Opcode::SubI32Imm), Operands::AluImm { dst, lhs, imm }) => {
                checks += 1;
                (
                    dst,
                    ScalarExpr::Binary {
                        op: if op == Opcode::AddI32Imm {
                            Arithmetic::AddI32
                        } else {
                            Arithmetic::SubI32
                        },
                        lhs: slots[lhs as usize]?.parameter()?,
                        rhs: Input::Immediate(imm),
                    },
                )
            }
            (Opcode::GetStructFieldScalar, Operands::AggregateRead { receiver, dst, .. })
                if (receiver as usize) < refs =>
            {
                checks += 1;
                (
                    dst,
                    ScalarExpr::Field {
                        ordinal: ordinal as u16,
                    },
                )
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
                let child = known[target as usize]?;
                if child.depth >= limit || child.ends[0] != 0 {
                    return None;
                }
                depth = depth.max(child.depth + 1);
                // Empty windows use zero on the wire and start after locals at entry.
                let base = scalar_base.max(locals as u32);
                ends[1] = ends[1].max(base.checked_add(child.ends[1])?);
                checks += usize::from(child.value.fallible());
                let v = child.value.substitute(slots.get(base as usize..)?)?;
                slots[locals..].fill(None);
                (dst, v)
            }
            _ => return None,
        };
        slots[dst as usize] = Some(value);
    }
    let value = slots[result as usize]?;
    // An overwritten checked computation or an unused inner trap cannot vanish.
    (checks == usize::from(value.fallible())).then_some(InlineTarget { value, depth, ends })
}
