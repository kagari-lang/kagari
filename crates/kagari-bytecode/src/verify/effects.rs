//! Conditional field reuse from verified operations and their exact direct callees.
//! The proof belongs to one intact product, independent of call substitution.

use super::{VerifyError, flow::VerifiedFlow, operands::Slot};
use crate::{
    catalog::check,
    word::{AggregateMember, DecodedInstruction, Opcode, Operands, numeric::scalar_operation},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::ids::FunctionRef;

/// The next scalar field read can copy its prior value on successful
/// fallthrough of this direct call. Require the same installed product
/// throughout the call chain. Keep the original operation on observation,
/// on entry from another path or when bindings could have changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldReuse {
    pub function: FunctionRef,
    /// Decoded ordinal of the direct call, including capture declarations.
    pub call: u32,
    /// Local scalar slot still holding the first read after the call.
    pub source: u16,
}

#[derive(Clone, Copy)]
struct Read {
    source: u16,
    receiver: u16,
    layout: u32,
    member: AggregateMember,
}

impl Read {
    fn scalar(op: DecodedInstruction) -> Option<Self> {
        if op.opcode == Opcode::GetStructFieldScalar
            && let Operands::AggregateRead {
                receiver,
                dst,
                layout,
                member,
            } = op.operands
        {
            Some(Self {
                source: dst as u16,
                receiver: receiver as u16,
                layout,
                member,
            })
        } else {
            None
        }
    }

    fn same_field(self, other: Self) -> bool {
        self.receiver == other.receiver
            && self.layout == other.layout
            && self.member == other.member
    }

    fn survives(self, write: Option<Slot>) -> bool {
        write != Some(Slot::Root(self.receiver)) && write != Some(Slot::Scalar(self.source))
    }
}

pub(super) fn field_reuses(
    flows: &[VerifiedFlow],
    decoded: &[Vec<DecodedInstruction>],
    cancel: &CancellationToken,
) -> Result<Vec<FieldReuse>, VerifyError> {
    let mut sites = Vec::new();
    for (id, flow) in flows.iter().enumerate() {
        let code = &decoded[id];
        for block in 0..flow.len() {
            check(cancel)?;
            let range = flow.operations(block);
            let mut prior: Option<Read> = None;
            for (ordinal, pair) in range.clone().zip(code[range].windows(2)) {
                check(cancel)?;
                let op = pair[0];
                if let Some(read) = prior
                    && read.survives(flow.operands.operations[ordinal].write)
                {
                    if local_computation(op) {
                        continue;
                    }
                    if op.opcode == Opcode::CallDirect
                        && Read::scalar(pair[1]).is_some_and(|next| read.same_field(next))
                    {
                        sites.push(FieldReuse {
                            function: FunctionRef::new(id),
                            call: ordinal as u32,
                            source: read.source,
                        });
                    }
                }
                prior = Read::scalar(op);
            }
        }
    }
    if !sites.is_empty() {
        let target = |site: &FieldReuse| {
            let op = decoded[site.function.index()][site.call as usize];
            let Operands::CallDirect { target, .. } = op.operands else {
                unreachable!("verified direct call")
            };
            target
        };
        let reachable = |i: usize| {
            let flow = &flows[i];
            let code = &decoded[i];
            (0..flow.len()).flat_map(move |block| &code[flow.operations(block)])
        };
        let blocked = field_barriers(flows.len(), sites.iter().map(target), reachable, cancel)?;
        // Preserve the ordinal order used by projection. A rejected site
        // should not reserve storage for the lifetime of the product.
        let mut kept = 0;
        for i in 0..sites.len() {
            check(cancel)?;
            if !blocked[target(&sites[i]) as usize] {
                sites[kept] = sites[i];
                kept += 1;
            }
        }
        sites.truncate(kept);
        sites.shrink_to_fit();
    }
    Ok(sites)
}

// Only traverse bodies demanded by actual rereads. Every reachable body
// is scanned at most once. Propagate a possible write or unknown effect
// back through each edge at most once, including recursive groups. A cycle
// alone can trap or fail to return, neither of which reaches the reread.
fn field_barriers<'a, I: Iterator<Item = &'a DecodedInstruction>>(
    count: usize,
    mut roots: impl Iterator<Item = u32>,
    reachable: impl Fn(usize) -> I,
    cancel: &CancellationToken,
) -> Result<Vec<bool>, VerifyError> {
    let mut callers = vec![Vec::new(); count];
    let mut visited = vec![false; count];
    let mut blocked = vec![false; count];
    let mut pending = Vec::new();
    let mut changed = Vec::new();
    while let Some(id) = pending.pop().or_else(|| roots.next()) {
        check(cancel)?;
        let i = id as usize;
        if visited[i] {
            continue;
        }
        visited[i] = true;
        for &op in reachable(i) {
            check(cancel)?;
            if let (Opcode::CallDirect, Operands::CallDirect { target, .. }) =
                (op.opcode, op.operands)
            {
                callers[target as usize].push(id);
                pending.push(target);
            } else if !preserves_fields(op) {
                blocked[i] = true;
                changed.push(id);
                break;
            }
        }
    }
    while let Some(id) = changed.pop() {
        check(cancel)?;
        for &caller in &callers[id as usize] {
            check(cancel)?;
            if !blocked[caller as usize] {
                blocked[caller as usize] = true;
                changed.push(caller);
            }
        }
    }
    Ok(blocked)
}

fn local_computation(op: DecodedInstruction) -> bool {
    matches!(
        op.opcode,
        Opcode::MoveToOutRef
            | Opcode::MoveToOutScalar
            | Opcode::MoveScalar
            | Opcode::MoveRef
            | Opcode::LoadImmI
            | Opcode::LoadConst
            | Opcode::LoadConstWide
    ) || scalar_operation(op).is_some()
}

// Reads of script storage and checked arithmetic may trap. A static
// read may execute its initializer, so it stays a barrier along with
// stores, allocations, suspension, dynamic calls and Host/Native access.
fn preserves_fields(op: DecodedInstruction) -> bool {
    matches!(
        op.opcode,
        Opcode::ReturnUnit
            | Opcode::ReturnRef
            | Opcode::ReturnScalar
            | Opcode::Trap
            | Opcode::GetStructFieldScalar
            | Opcode::GetStructFieldRef
            | Opcode::GetTupleFieldScalar
            | Opcode::GetTupleFieldRef
            | Opcode::ReadCellScalar
            | Opcode::ReadCellRef
            | Opcode::GetEnumPayloadScalar
            | Opcode::GetEnumPayloadRef
            | Opcode::EnumTag
            | Opcode::TestEnumVariant
            | Opcode::ArrayGetScalar
            | Opcode::ArrayGetRef
    ) || op.branch_offset_base().is_some()
        || local_computation(op)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::word::{ResultSlot, decode_at, encode};

    #[test]
    fn recursive_callers_preserve_fields_until_a_static_initializer_can_run() {
        let op =
            |opcode, operands| decode_at(encode(opcode, operands).unwrap().as_words(), 0).unwrap();
        let call = |target| {
            op(
                Opcode::CallDirect,
                Operands::CallDirect {
                    ref_base: 0,
                    scalar_base: 1,
                    result: ResultSlot::Unit,
                    target,
                },
            )
        };
        let ret = op(Opcode::ReturnUnit, Operands::None);
        let load = |opcode| op(opcode, Operands::Index { reg: 0, index: 0 });
        let mut bodies = [
            vec![call(1), ret],
            vec![call(2), ret],
            vec![
                load(Opcode::LoadConst),
                op(
                    Opcode::JumpIfFalse,
                    Operands::Branch {
                        condition: 0,
                        offset: 3,
                    },
                ),
                call(1),
                load(Opcode::LoadConst),
                ret,
            ],
            vec![ret],
        ];
        let barriers = |bodies: &[Vec<DecodedInstruction>]| {
            field_barriers(
                bodies.len(),
                [0, 3].into_iter(),
                |i| bodies[i].iter(),
                &CancellationToken::default(),
            )
            .unwrap()
        };
        assert_eq!(barriers(&bodies), [false; 4]);
        // Discover this barrier after the recursive edge, then propagate
        // through the cycle and its caller without blocking the unrelated root.
        bodies[2][3] = load(Opcode::LoadStaticScalar);
        assert_eq!(barriers(&bodies), [true, true, true, false]);
    }
}
