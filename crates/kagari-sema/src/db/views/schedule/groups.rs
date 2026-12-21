//! Resolve package cycles after signature and constant preparation.

use super::{Group, Schedule};
use crate::components;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_hir::collections::{HashMap, HashSet};
use kagari_source::identity::FileId;

impl Schedule<'_> {
    // Already checked modules still contribute edges. A package cannot
    // bypass its suppliers when a caller has checked one of its files.
    pub(super) fn groups<E>(
        &self,
        inputs: &HashMap<FileId, E>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Group>, Cancelled> {
        let mut packages = HashMap::default();
        let mut edges = HashSet::default();
        let mut files = Vec::with_capacity(inputs.len());
        for identity in self.order {
            cancel.check()?;
            let next = packages.len();
            let consumer = *packages.entry(identity.package()).or_insert(next);
            let node = self.graph.node(identity).expect("reachable module");
            if inputs.contains_key(&node.file) {
                files.push((consumer, node.file));
            }
            for dependency in node.dependencies() {
                cancel.check()?;
                if dependency.package() != identity.package() {
                    let next = packages.len();
                    let supplier = *packages.entry(dependency.package()).or_insert(next);
                    edges.insert((supplier, consumer));
                }
            }
        }
        observe::count("sema.packages", packages.len());
        observe::count("sema.edges", edges.len());
        if observe::enabled() {
            let reciprocal = edges
                .iter()
                .filter(|&&(a, b)| edges.contains(&(b, a)))
                .count();
            observe::count("sema.reciprocal_edges", reciprocal);
        }
        let mut forward = vec![Vec::new(); packages.len()];
        let mut reverse = vec![Vec::new(); packages.len()];
        for (supplier, consumer) in edges {
            cancel.check()?;
            forward[supplier].push(consumer);
            reverse[consumer].push(supplier);
        }
        let mut group = vec![0; packages.len()];
        drop(packages);
        let count = components::partition(
            &reverse,
            |i| &forward[i],
            |i| i,
            |package, index| group[package] = index,
            cancel,
        )?;
        drop(reverse);
        observe::count("sema.components", count);
        let mut groups = (0..count).map(|_| Group::default()).collect::<Vec<_>>();
        for (package, file) in files {
            cancel.check()?;
            groups[group[package]].files.push(file);
        }
        for (source, outgoing) in forward.into_iter().enumerate() {
            cancel.check()?;
            let from = group[source];
            for consumer in outgoing {
                cancel.check()?;
                let to = group[consumer];
                if from != to && groups[from].consumers.insert(to) {
                    groups[to].pending += 1;
                }
            }
        }
        Ok(groups)
    }
}
