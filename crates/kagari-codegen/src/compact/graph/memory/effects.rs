//! A may-write summary for managed fields. Words at large offsets share
//! the last bucket. Collisions only inhibit reuse. Unknown calls, including
//! static initialization, can write through arbitrary aliases.
use super::{Binding, Budget, Error, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    CallTarget, FieldLayout, InstalledOp, JitBody, JitInstruction as Op, NativeEffect, Transfer,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) struct Words(u64);

impl Words {
    const ANY: Self = Self(u64::MAX);

    pub(super) fn field(layout: FieldLayout, transfer: Transfer) -> Self {
        let Some(start) = layout.word(transfer) else {
            return Self::ANY;
        };
        let width = match transfer {
            Transfer::ReadGroup(ids) | Transfer::WriteGroup(ids) => ids.width(),
            _ => 1,
        };
        let mut bits = 0;
        for word in start as usize..start as usize + width {
            bits |= 1 << word.min(63);
        }
        Self(bits)
    }

    pub(super) fn overlaps(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

/// A write summary says nothing about bank relocation. Even an installed
/// primitive may replay its original call in a general entry.
pub(super) fn root_barrier(op: &Op) -> bool {
    op.effect() == NativeEffect::Runtime || matches!(op, Op::Primitive { .. } | Op::Probe { .. })
}

enum Effect {
    Local(Words),
    Current(usize),
}

fn classify(op: &Op) -> Effect {
    let writes = match *op {
        Op::Field {
            layout,
            transfer:
                transfer @ (Transfer::WriteRoot(_) | Transfer::WriteGroup(_) | Transfer::WriteScalar(_)),
            ..
        } => Words::field(layout, transfer),
        Op::Direct(ref call) if call.captures.is_none() => return Effect::Current(call.target),
        Op::Call(site) if let CallTarget::Current(target) = site.target => {
            return Effect::Current(target as usize);
        }
        Op::StaticRoot { .. }
        | Op::Effect { .. }
        | Op::Direct(_)
        | Op::Call(_)
        | Op::Dispatch(_)
        | Op::Primitive {
            kind:
                InstalledOp::NewBuffer(_)
                | InstalledOp::UnitLeaf(_)
                | InstalledOp::StringSlice
                | InstalledOp::StringCompare(_),
            ..
        } => Words::ANY,
        // An array write cannot overwrite a field in a struct or a cell.
        Op::ProductArray { .. }
        | Op::Array { .. }
        | Op::Field { .. }
        | Op::CopyRoot { .. }
        | Op::Probe { .. }
        | Op::Poll { .. }
        | Op::ReleaseWindow
        | Op::FrameFits { .. }
        | Op::ClearRoot { .. }
        | Op::StageRoot { .. }
        | Op::Copy { .. }
        | Op::Construct(_)
        | Op::Allocate(_)
        | Op::Primitive { .. }
        | Op::Constant { .. }
        | Op::Literal { .. }
        | Op::Numeric { .. }
        | Op::Enum { .. }
        | Op::Equal { .. }
        | Op::Hash { .. }
        | Op::BindArrayLength { .. }
        | Op::Concat { .. }
        | Op::ArrayRepeat { .. } => Words::default(),
    };
    Effect::Local(writes)
}

pub(super) struct Effects(Vec<Words>);

impl Effects {
    /// Propagate dirtied words backwards, including through recursive
    /// components. Missing bodies are barriers even on a bound path.
    pub(super) fn derive(
        bodies: &[Option<JitBody>],
        binding: Binding,
        budget: &mut Budget,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        if binding == Binding::Rebindable {
            return Ok(Self(Vec::new()));
        }
        let n = bodies.len();
        budget.spend(n, n * 64)?;
        let mut writes = vec![Words::default(); n];
        let mut callers = vec![Vec::new(); n];
        for (id, body) in bodies.iter().enumerate() {
            check_cancel(cancel)?;
            let Some(body) = body else {
                writes[id] = Words::ANY;
                continue;
            };
            for op in body.blocks.iter().flat_map(|b| &b.instructions) {
                check_cancel(cancel)?;
                budget.spend(1, 0)?;
                match classify(op) {
                    Effect::Local(set) => writes[id].0 |= set.0,
                    Effect::Current(target) if target < n => {
                        budget.spend(1, 32)?;
                        callers[target].push(id);
                    }
                    Effect::Current(_) => writes[id] = Words::ANY,
                }
                if writes[id] == Words::ANY {
                    break;
                }
            }
        }
        let mut pending: Vec<_> = (0..n).filter(|&i| writes[i].0 != 0).collect();
        let mut queued: Vec<_> = writes.iter().map(|w| w.0 != 0).collect();
        while let Some(id) = pending.pop() {
            queued[id] = false;
            for &caller in &callers[id] {
                check_cancel(cancel)?;
                budget.spend(1, 0)?;
                if writes[id].0 & !writes[caller].0 != 0 {
                    writes[caller].0 |= writes[id].0;
                    if !queued[caller] {
                        pending.push(caller);
                        queued[caller] = true;
                    }
                }
            }
        }
        Ok(Self(writes))
    }

    /// A negative answer can depend on the selected implementation.
    pub(super) fn clobbers(
        &self,
        op: &Op,
        field: Words,
        bound: &mut Vec<usize>,
        budget: &mut Budget,
    ) -> Result<bool, Error> {
        Ok(match classify(op) {
            Effect::Local(writes) => field.overlaps(writes),
            Effect::Current(id) => {
                if field.overlaps(self.0.get(id).copied().unwrap_or(Words::ANY)) {
                    return Ok(true);
                }
                budget.spend(1, 32)?;
                bound.push(id);
                false
            }
        })
    }
}

/// A successful read proof can cross an ordinary Runtime call with no
/// machine edge. Follow only those proofs, including recursive groups and
/// expanded bodies, under the shared summary budget. Earlier read edits
/// cannot change the writes, scopes or calls used by the summary.
pub(super) fn sources(
    bodies: &[Option<JitBody>],
    mut pending: Vec<usize>,
    budget: &mut Budget,
    cancel: &CancellationToken,
) -> Result<Box<[usize]>, Error> {
    let mut visited = BTreeSet::new();
    let mut sources = BTreeSet::new();
    while let Some(id) = pending.pop() {
        check_cancel(cancel)?;
        budget.spend(1, 96)?;
        if !visited.insert(id) {
            continue;
        }
        let body = bodies[id]
            .as_ref()
            .expect("missing bodies clobber every field");
        sources.insert(id);
        for scope in &body.ssa.working.scopes {
            check_cancel(cancel)?;
            budget.spend(1, 48)?;
            sources.insert(scope.target);
        }
        for op in body.blocks.iter().flat_map(|block| &block.instructions) {
            check_cancel(cancel)?;
            budget.spend(1, 0)?;
            if let Effect::Current(target) = classify(op) {
                budget.spend(1, 16)?;
                pending.push(target);
            }
        }
    }
    Ok(sources.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compact::graph::OptConfig;
    use kagari_exec::jit::{DirectCall, JitBlock, JitSlot, ScalarTerminator};

    #[test]
    fn initialization_after_a_recursive_call_clobbers_the_whole_component() {
        let call = |target| {
            Op::Direct(Box::new(DirectCall {
                slot: None,
                scalar_receiver: false,
                captures: None,
                pc: 0,
                target,
                args: Default::default(),
                result: JitSlot::Empty,
            }))
        };
        let body = |instructions| {
            Some(JitBody {
                overflow: Default::default(),
                group_result: None,
                export_leaf: None,
                scalar_receiver: false,
                slots: vec![],
                param_count: 0,
                refs: Box::default(),
                ref_count: 0,
                outgoing_refs: 0,
                outgoing_scalars: 0,
                ssa: Default::default(),
                blocks: vec![JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions,
                    terminator: ScalarTerminator::Return {
                        pc: 1,
                        value: JitSlot::Empty,
                    },
                }],
            })
        };
        let mut image = [
            body(vec![call(1)]),
            body(vec![call(2)]),
            body(vec![call(1)]),
            body(vec![]),
        ];
        let writes = |image: &[Option<JitBody>]| {
            let effects = Effects::derive(
                image,
                Binding::Current,
                &mut Budget::new(OptConfig::default()),
                &CancellationToken::default(),
            )
            .unwrap();
            let mut budget = Budget::new(OptConfig::default());
            [0, 1, 2, 3].map(|i| {
                effects
                    .clobbers(&call(i), Words(1), &mut vec![], &mut budget)
                    .unwrap()
            })
        };
        assert_eq!(writes(&image), [false; 4]);
        image[2].as_mut().unwrap().blocks[0]
            .instructions
            .push(Op::StaticRoot {
                pc: 1,
                slot: None,
                dst: 0,
            });
        assert_eq!(writes(&image), [true, true, true, false]);
        image[2] = None;
        assert_eq!(writes(&image), [true, true, true, false]);
    }
}
