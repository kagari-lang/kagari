//! A positive countdown can consume an inclusive upper bound. For
//! example, after filling [0, n), either i = 0 or the last i + 1 is
//! at most n. In either case 0 < i implies 0 <= i - 1 < n.
use super::{Access, Definition, Definitions, Guards, Limit, Proof, original};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::jit::JitBody;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Steps {
    pub(super) up: BTreeMap<u32, u32>,
    pub(super) down: BTreeMap<u32, u32>,
}

impl Steps {
    pub(super) fn discharge(
        &self,
        body: &JitBody,
        defs: &Definitions,
        proofs: &mut Guards,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        if self.down.is_empty() {
            return Ok(());
        }
        let mut accesses = Vec::new();
        for block in &body.blocks {
            cancel.check()?;
            for op in &block.instructions {
                cancel.check()?;
                let Some(Access {
                    pc,
                    receiver,
                    index,
                    ..
                }) = Access::of(op, &body.ssa.operands)
                else {
                    continue;
                };
                if let Some(Definition::Widened(index)) = defs.get(&original(index, defs))
                    && let Some(&start) = self.down.get(&original(*index, defs))
                    && let Some(Definition::Count(count)) = defs.get(&receiver)
                    && let Some(Definition::Widened(limit)) = defs.get(&original(*count, defs))
                {
                    accesses.push((pc, start, original(*limit, defs)));
                }
            }
        }
        if accesses.is_empty() {
            return Ok(());
        }
        let mut columns = BTreeMap::new();
        for join in &body.ssa.joins {
            for (param, inputs) in join.columns() {
                cancel.check()?;
                columns.insert(param, inputs);
            }
        }
        // Only immutable ABI inputs can name a symbolic upper bound.
        // A self-tail restart supplies a new join, never a new ABI input.
        let mut flow = Bounds::default();
        for &(_, start, _) in &accesses {
            flow.demand(start);
        }
        while let Some(id) = flow.needed.pop() {
            cancel.check()?;
            if let Some(&inputs) = columns.get(&id) {
                for &value in inputs {
                    cancel.check()?;
                    flow.link(original(value, defs), id);
                }
            } else if let Some(&base) = self.down.get(&id) {
                flow.link(base, id);
            } else if matches!(defs.get(&id), Some(Definition::Limit(Limit::Constant(0)))) {
                flow.pending.push((id, Cap::Zero));
            } else {
                let limit = self.up.get(&id).copied().unwrap_or(id);
                let cap = if (limit as usize) < body.param_count {
                    Cap::Input(limit)
                } else {
                    Cap::Unknown
                };
                flow.pending.push((id, cap));
            }
        }
        flow.propagate(cancel)?;
        for (pc, start, limit) in accesses {
            cancel.check()?;
            if flow.nodes[&start].cap == Some(Cap::Input(limit)) {
                proofs.0.insert(pc, Proof::InRange);
            }
        }
        Ok(())
    }
}

// The only symbolic interval is x <= max(0, input). A decrement
// cannot raise this bound. Every outside input of a cycle must agree.
// No seed means no proof. Each demanded edge propagates at most three
// changes, independent of the trip count and the order of the blocks.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Cap {
    Zero,
    Input(u32),
    Unknown,
}

#[derive(Default)]
struct Node {
    cap: Option<Cap>,
    users: Vec<u32>,
}

#[derive(Default)]
struct Bounds {
    nodes: BTreeMap<u32, Node>,
    needed: Vec<u32>,
    pending: Vec<(u32, Cap)>,
}

impl Bounds {
    fn demand(&mut self, id: u32) -> &mut Node {
        self.nodes.entry(id).or_insert_with(|| {
            self.needed.push(id);
            Node::default()
        })
    }

    fn link(&mut self, src: u32, dst: u32) {
        self.demand(src).users.push(dst);
    }

    fn propagate(&mut self, cancel: &CancellationToken) -> Result<(), Cancelled> {
        while let Some((id, cap)) = self.pending.pop() {
            cancel.check()?;
            let node = self.nodes.get_mut(&id).expect("demanded input");
            let next = match node.cap {
                None | Some(Cap::Zero) => cap,
                Some(old) if old == cap || cap == Cap::Zero => continue,
                _ => Cap::Unknown,
            };
            if node.cap != Some(next) {
                node.cap = Some(next);
                for &user in &node.users {
                    cancel.check()?;
                    self.pending.push((user, next));
                }
            }
        }
        Ok(())
    }
}
