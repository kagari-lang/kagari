//! Canonical ordinals and a frozen condensation of the module graph.

use super::{ModuleIdx, SccId};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
};
use std::collections::HashMap;

struct Rows<T> {
    ends: Vec<usize>,
    entries: Vec<T>,
}

impl<T> Default for Rows<T> {
    fn default() -> Self {
        Self {
            ends: Vec::new(),
            entries: Vec::new(),
        }
    }
}

impl<T> Rows<T> {
    fn finish_row(&mut self) {
        self.ends.push(self.entries.len());
    }

    fn get(&self, row: usize) -> &[T] {
        let start = row.checked_sub(1).map_or(0, |previous| self.ends[previous]);
        &self.entries[start..self.ends[row]]
    }
}

pub(super) struct Topology {
    pub(super) modules: HashMap<ModuleIdentity, ModuleIdx>,
    pub(super) identities: Box<[ModuleIdentity]>,
    component_of: Box<[SccId]>,
    members: Rows<ModuleIdx>,
    dependencies: Rows<SccId>,
}

impl Topology {
    /// Consumes distinct representative nodes in `ModuleIdentity` order.
    pub(super) fn build<'a>(
        nodes: impl IntoIterator<Item = (&'a ModuleIdentity, &'a [ModuleIdentity])>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        cancel.check()?;
        let mut modules = HashMap::new();
        let mut identities = Vec::new();
        let mut direct = Vec::new();
        let mut previous = None;
        for (module, dependencies) in nodes {
            cancel.check()?;
            debug_assert!(previous.is_none_or(|previous| previous < module));
            previous = Some(module);
            modules.insert(module.clone(), ModuleIdx::at(direct.len()));
            identities.push(module.clone());
            direct.push(dependencies);
        }
        let edges = Edges::build(&modules, direct, cancel)?;
        let finish = edges.finish_order(cancel)?;
        let mut component_of = edges.components(finish, cancel)?;
        let members = canonical_members(&mut component_of, cancel)?;
        let dependencies = condensed_edges(&edges.forward, &component_of, &members, cancel)?;
        cancel.check()?;
        Ok(Self {
            modules,
            identities: identities.into_boxed_slice(),
            component_of: component_of.into_boxed_slice(),
            members,
            dependencies,
        })
    }

    pub(super) fn component(&self, module: &ModuleIdentity) -> Option<SccId> {
        let module = self.modules.get(module)?;
        Some(self.component_of[module.offset()])
    }

    pub(super) fn members(&self, component: SccId) -> &[ModuleIdx] {
        self.members.get(component.offset())
    }

    pub(super) fn dependencies(&self, component: SccId) -> &[SccId] {
        self.dependencies.get(component.offset())
    }
}

struct Edges {
    forward: Rows<ModuleIdx>,
    reverse: Vec<Vec<ModuleIdx>>,
}

impl Edges {
    fn build(
        modules: &HashMap<ModuleIdentity, ModuleIdx>,
        direct: Vec<&[ModuleIdentity]>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let mut forward = Rows::default();
        let mut reverse = vec![Vec::new(); direct.len()];
        for (index, dependencies) in direct.into_iter().enumerate() {
            cancel.check()?;
            let source = ModuleIdx::at(index);
            for dependency in dependencies {
                cancel.check()?;
                // Like the original catalog closure, stop at absent graph nodes.
                if let Some(&target) = modules.get(dependency) {
                    forward.entries.push(target);
                    reverse[target.offset()].push(source);
                }
            }
            forward.finish_row();
        }
        Ok(Self { forward, reverse })
    }

    // Iterative Kosaraju: finish on forward edges, then walk reverse edges in
    // decreasing finish order. A frame advances one edge at a time so even a
    // large package hub does not defer a cancellation check.
    fn finish_order(&self, cancel: &CancellationToken) -> Result<Vec<ModuleIdx>, Cancelled> {
        let mut finish = Vec::with_capacity(self.reverse.len());
        let mut visited = vec![false; self.reverse.len()];
        let mut frames = Vec::new();
        for index in 0..visited.len() {
            cancel.check()?;
            if visited[index] {
                continue;
            }
            visited[index] = true;
            frames.push((ModuleIdx::at(index), 0));
            while let Some((module, next)) = frames.last_mut() {
                cancel.check()?;
                if let Some(&target) = self.forward.get(module.offset()).get(*next) {
                    *next += 1;
                    if !visited[target.offset()] {
                        visited[target.offset()] = true;
                        frames.push((target, 0));
                    }
                } else {
                    finish.push(*module);
                    frames.pop();
                }
            }
        }
        Ok(finish)
    }

    fn components(
        &self,
        finish: Vec<ModuleIdx>,
        cancel: &CancellationToken,
    ) -> Result<Vec<SccId>, Cancelled> {
        let mut component_of = vec![SccId::UNASSIGNED; finish.len()];
        let mut count = 0;
        let mut pending = Vec::new();
        for root in finish.into_iter().rev() {
            cancel.check()?;
            if component_of[root.offset()] != SccId::UNASSIGNED {
                continue;
            }
            let component = SccId::at(count);
            count += 1;
            component_of[root.offset()] = component;
            pending.push(root);
            while let Some(module) = pending.pop() {
                cancel.check()?;
                for &target in &self.reverse[module.offset()] {
                    cancel.check()?;
                    if component_of[target.offset()] == SccId::UNASSIGNED {
                        component_of[target.offset()] = component;
                        pending.push(target);
                    }
                }
            }
        }
        Ok(component_of)
    }
}

fn canonical_members(
    component_of: &mut [SccId],
    cancel: &CancellationToken,
) -> Result<Rows<ModuleIdx>, Cancelled> {
    // Number components by their lowest module ordinal, not DFS discovery order.
    let mut remap = vec![SccId::UNASSIGNED; component_of.len()];
    let mut grouped = Vec::<Vec<ModuleIdx>>::new();
    for (index, component) in component_of.iter_mut().enumerate() {
        cancel.check()?;
        let canonical = &mut remap[component.offset()];
        if *canonical == SccId::UNASSIGNED {
            *canonical = SccId::at(grouped.len());
            grouped.push(Vec::new());
        }
        *component = *canonical;
        grouped[canonical.offset()].push(ModuleIdx::at(index));
    }
    let mut members = Rows {
        ends: Vec::with_capacity(grouped.len()),
        entries: Vec::with_capacity(component_of.len()),
    };
    for group in grouped {
        cancel.check()?;
        members.entries.extend(group);
        members.finish_row();
    }
    Ok(members)
}

fn condensed_edges(
    forward: &Rows<ModuleIdx>,
    component_of: &[SccId],
    members: &Rows<ModuleIdx>,
    cancel: &CancellationToken,
) -> Result<Rows<SccId>, Cancelled> {
    let mut dependencies = Rows::default();
    let mut last_source = vec![SccId::UNASSIGNED; members.ends.len()];
    for index in 0..members.ends.len() {
        cancel.check()?;
        let source = SccId::at(index);
        for module in members.get(index) {
            cancel.check()?;
            for target in forward.get(module.offset()) {
                cancel.check()?;
                let target = component_of[target.offset()];
                let last = &mut last_source[target.offset()];
                if target != source && *last != source {
                    *last = source;
                    dependencies.entries.push(target);
                }
            }
        }
        dependencies.finish_row();
    }
    Ok(dependencies)
}
