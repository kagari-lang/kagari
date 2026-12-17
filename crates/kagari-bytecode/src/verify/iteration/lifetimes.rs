//! Group protocol operations by values that actually flow between them.
//! A physical local can hold many unrelated ranges, cursors and options.
//! An unrecognized use rejects only the definitions reaching that use.

use super::Site;
use crate::verify::{flow::VerifiedFlow, roots};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::collections::BTreeMap;

const EXTERNAL: usize = 0;

struct Components {
    parent: Vec<usize>,
}

impl Components {
    fn root(&mut self, mut node: usize) -> usize {
        while self.parent[node] != node {
            self.parent[node] = self.parent[self.parent[node]];
            node = self.parent[node];
        }
        node
    }

    fn join(&mut self, a: usize, b: usize) {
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
            for &next in flow.successors(block) {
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
                groups.join(node, EXTERNAL);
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

pub(super) fn groups(
    flow: &VerifiedFlow,
    sites: &BTreeMap<usize, Site>,
    watched: &[bool],
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, Vec<usize>>, Cancelled> {
    let mut owner = vec![EXTERNAL; flow.operands.operations.len()];
    let mut locals = Vec::from_iter((0..watched.len()).map(|_| Local::default()));
    let mut groups = Components {
        parent: (0..=sites.len()).collect(),
    };
    for (node, (&ordinal, site)) in (1..).zip(sites) {
        cancel.check()?;
        for &offset in site.offsets() {
            let i = ordinal + offset;
            owner[i] = node;
            let op = &flow.operands.operations[i];
            for slot in roots::reads(op).chain(roots::writes(op)) {
                locals[slot].relevant = true;
                if watched[slot] {
                    groups.join(node, EXTERNAL);
                }
            }
        }
    }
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
                        node: owner[i],
                        write,
                    });
                }
            }
        }
    }
    // Scratch is shared across locals. Each live incoming slot visits
    // each edge at most once, bounded by the verified bank and CFG.
    let mut edges = Edges::new(flow, cancel)?;
    for local in locals {
        cancel.check()?;
        if local.relevant {
            edges.connect(local, &mut groups, cancel)?;
        }
    }
    let mut private = BTreeMap::<_, Vec<_>>::new();
    for (node, &ordinal) in (1..).zip(sites.keys()) {
        cancel.check()?;
        let root = groups.root(node);
        if root != EXTERNAL {
            private.entry(root).or_default().push(ordinal);
        }
    }
    Ok(private)
}
