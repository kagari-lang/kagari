//! A forward edge to v starts at idom(v) or inside a sibling subtree.
//! Collapse dependencies between siblings at each dominator. This exposes
//! multi-entry cycles even below a single-entry natural loop.
use crate::invalid;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{check_cancel, graph::Analysis},
    diagnostic::BackendCompileError as Error,
};
use kagari_exec::jit::BlockParams;

#[derive(Default)]
pub(super) struct Node {
    pub header: bool,
    pub children: Vec<Vec<usize>>,
}

pub(super) fn derive(facts: &Analysis, cancel: &CancellationToken) -> Result<Vec<Node>, Error> {
    let dom = &facts.dominance;
    let n = dom.order.len();
    let mut nodes: Vec<_> = (0..n).map(|_| Node::default()).collect();
    let mut rank = vec![0; n];
    let mut children = vec![Vec::new(); n];
    for (i, &id) in dom.order.iter().enumerate() {
        rank[id] = i;
        if let Some(parent) = dom.parent(id) {
            children[parent].push(id);
        }
    }
    let mut reducible = true;
    for &to in &dom.order {
        check_cancel(cancel)?;
        for &from in &dom.predecessors[to] {
            if from == BlockParams::ENTRY {
                continue;
            }
            let from = from as usize;
            if rank[from] >= rank[to] {
                if dom.dominates(to, from) {
                    nodes[to].header = true;
                } else {
                    reducible = false;
                }
            }
        }
    }
    if reducible {
        for (node, list) in nodes.iter_mut().zip(children) {
            node.children = list.into_iter().map(|id| vec![id]).collect();
        }
        return Ok(nodes);
    }

    // Number subtrees contiguously for logarithmic child lookup. RPO
    // alone need not keep a dominator's descendants together.
    let mut pre = vec![0; n];
    let mut stack = vec![0];
    let mut time = 0;
    while let Some(id) = stack.pop() {
        check_cancel(cancel)?;
        pre[id] = time;
        time += 1;
        stack.extend(children[id].iter().rev().copied());
    }
    let mut out = vec![Vec::new(); n];
    let mut incoming = vec![Vec::new(); n];
    for &to in &dom.order[1..] {
        let parent = dom.parent(to).ok_or_else(|| invalid("missing dominator"))?;
        for &from in &dom.predecessors[to] {
            check_cancel(cancel)?;
            let from = from as usize;
            if parent == from || dom.dominates(to, from) {
                continue;
            }
            let siblings = &children[parent];
            let end = siblings.partition_point(|&id| pre[id] <= pre[from]);
            let &source = siblings[..end]
                .last()
                .ok_or_else(|| invalid("missing sibling"))?;
            if !dom.dominates(source, from) {
                return Err(invalid("invalid sibling edge"));
            }
            out[source].push(to);
            incoming[to].push(source);
        }
    }

    // Iterative Kosaraju. The sibling graphs are disjoint, so the second
    // pass produces topologically ordered children for every parent.
    let mut seen = vec![false; n];
    let mut post = Vec::new();
    let mut work = Vec::new();
    for &root in dom.order[1..].iter().rev() {
        work.push((root, false));
        while let Some((id, done)) = work.pop() {
            check_cancel(cancel)?;
            if done {
                post.push(id);
            } else if !seen[id] {
                seen[id] = true;
                work.push((id, true));
                work.extend(out[id].iter().map(|&next| (next, false)));
            }
        }
    }
    for root in post.into_iter().rev() {
        if !seen[root] {
            continue;
        }
        let mut component = Vec::new();
        stack.push(root);
        while let Some(id) = stack.pop() {
            check_cancel(cancel)?;
            if seen[id] {
                seen[id] = false;
                component.push(id);
                stack.extend(incoming[id].iter().copied());
            }
        }
        let parent = dom
            .parent(root)
            .ok_or_else(|| invalid("missing component parent"))?;
        nodes[parent].children.push(component);
    }
    Ok(nodes)
}
