//! Group protocol operations by values that actually flow between them.
//! A physical local can hold many unrelated ranges, cursors and options.
//! An unrecognized use rejects only the definitions reaching that use.

use super::Site;
use crate::verify::{
    flow::VerifiedFlow,
    lifetimes::{self, Components, EXTERNAL},
    roots,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use std::collections::BTreeMap;

pub(super) fn groups(
    flow: &VerifiedFlow,
    sites: &BTreeMap<usize, Site>,
    watched: &[bool],
    cancel: &CancellationToken,
) -> Result<BTreeMap<usize, Vec<usize>>, Cancelled> {
    let mut owner = vec![EXTERNAL; flow.operands.operations.len()];
    let mut locals = vec![false; watched.len()];
    let mut groups = Components::new();
    for (&ordinal, site) in sites {
        let node = groups.node();
        cancel.check()?;
        for &offset in site.offsets() {
            let i = ordinal + offset;
            owner[i] = node;
            let op = &flow.operands.operations[i];
            for slot in roots::reads(op).chain(roots::writes(op)) {
                locals[slot] = true;
                if watched[slot] {
                    groups.join(node, EXTERNAL);
                }
            }
        }
    }
    lifetimes::connect(
        flow,
        &mut groups,
        &locals,
        |i| owner[i],
        |_| EXTERNAL,
        cancel,
    )?;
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
