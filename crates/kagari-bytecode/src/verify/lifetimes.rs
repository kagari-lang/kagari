//! Connect verified reads with every reaching definition of a typed root.
//! Node zero denotes an operation that still needs the ordinary representation.

use super::{flow::VerifiedFlow, roots};
use kagari_base::cancellation::{CancellationToken, Cancelled};

pub(super) const EXTERNAL: usize = 0;

pub(super) struct Components {
    parent: Vec<usize>,
}

impl Components {
    pub(super) fn new() -> Self {
        Self {
            parent: vec![EXTERNAL],
        }
    }

    pub(super) fn node(&mut self) -> usize {
        let id = self.parent.len();
        self.parent.push(id);
        id
    }

    pub(super) fn root(&mut self, mut node: usize) -> usize {
        while self.parent[node] != node {
            self.parent[node] = self.parent[self.parent[node]];
            node = self.parent[node];
        }
        node
    }

    pub(super) fn join(&mut self, a: usize, b: usize) {
        let a = self.root(a);
        let b = self.root(b);
        self.parent[a.max(b)] = a.min(b);
    }
}

struct Access {
    block: usize,
    node: usize,
    write: bool,
}

#[derive(Default)]
struct Local {
    relevant: bool,
    accesses: Vec<Access>,
}

struct Edges {
    predecessors: Vec<Vec<usize>>,
    end: Vec<Option<usize>>,
    touched: Vec<usize>,
    pending: Vec<(usize, usize)>,
}

impl Edges {
    fn new(flow: &VerifiedFlow, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut predecessors = vec![Vec::new(); flow.len()];
        for block in 0..flow.len() {
            for &next in flow.destinations(block) {
                cancel.check()?;
                predecessors[next as usize].push(block);
            }
        }
        Ok(Self {
            predecessors,
            end: vec![None; flow.len()],
            touched: Vec::new(),
            pending: Vec::new(),
        })
    }

    // The first read consumes the incoming value until a write splits
    // its lifetime. A predecessor with no access passes the request back
    // once. At a join every possible writer must agree, including entry.
    fn connect(
        &mut self,
        local: Local,
        groups: &mut Components,
        entry: usize,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        for Access { block, node, write } in local.accesses {
            cancel.check()?;
            if let Some(previous) = self.end[block] {
                if !write {
                    groups.join(previous, node);
                }
            } else {
                self.touched.push(block);
                if !write {
                    self.pending.push((block, node));
                }
            }
            self.end[block] = Some(node);
        }
        while let Some((block, node)) = self.pending.pop() {
            cancel.check()?;
            if block == 0 {
                groups.join(node, entry);
            }
            for &pred in &self.predecessors[block] {
                cancel.check()?;
                if let Some(source) = self.end[pred] {
                    groups.join(source, node);
                } else {
                    self.end[pred] = Some(node);
                    self.touched.push(pred);
                    self.pending.push((pred, node));
                }
            }
        }
        for block in self.touched.drain(..) {
            cancel.check()?;
            self.end[block] = None;
        }
        Ok(())
    }
}

pub(super) fn connect(
    flow: &VerifiedFlow,
    groups: &mut Components,
    relevant: &[bool],
    owner: impl Fn(usize) -> usize,
    entry: impl Fn(usize) -> usize,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut locals = relevant
        .iter()
        .map(|&relevant| Local {
            relevant,
            accesses: Vec::new(),
        })
        .collect::<Vec<_>>();
    for block in 0..flow.len() {
        for i in flow.operations(block) {
            cancel.check()?;
            let op = &flow.operands.operations[i];
            for (slot, write) in roots::reads(op)
                .map(|s| (s, false))
                .chain(roots::writes(op).map(|s| (s, true)))
            {
                cancel.check()?;
                if locals[slot].relevant {
                    locals[slot].accesses.push(Access {
                        block,
                        node: owner(i),
                        write,
                    });
                }
            }
        }
    }
    // Scratch is shared across locals. Each live incoming slot visits
    // each edge at most once, bounded by the verified bank and CFG.
    let mut edges = Edges::new(flow, cancel)?;
    for (slot, local) in locals.into_iter().enumerate() {
        cancel.check()?;
        if local.relevant {
            edges.connect(local, groups, entry(slot), cancel)?;
        }
    }
    Ok(())
}
