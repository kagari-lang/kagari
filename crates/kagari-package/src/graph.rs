//! Whole-workspace acquisition and exact dependency graphs.

mod resolve;

use crate::{
    error::PackageError,
    host::HostSourcePackage,
    identity::{PackageFamily, PackageSelection},
    input::InputTree,
    lock::{Lockfile, ResolutionOptions},
    manifest::PackageManifest,
    workspace::{WorkspaceInputs, WorkspaceLimits},
};
use kagari_base::{cancellation::CancellationToken, identity::PackageDependency};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Acquisition limits for a complete workspace dependency graph.
#[derive(Debug, Clone, Copy)]
pub struct GraphLimits {
    pub max_packages: usize,
    pub max_edges: usize,
    pub workspace: WorkspaceLimits,
}

impl Default for GraphLimits {
    fn default() -> Self {
        Self {
            max_packages: usize::MAX,
            max_edges: usize::MAX,
            workspace: WorkspaceLimits::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum PackageSource {
    Local { directory: String },
    Host(Arc<HostSourcePackage>),
}

/// A resolved package whose alias edges name exact selections.
#[derive(Debug, Clone)]
pub struct ResolvedPackage {
    pub(crate) selection: PackageSelection,
    pub(crate) manifest: PackageManifest,
    pub(crate) dependencies: BTreeMap<String, PackageSelection>,
    pub(crate) source: PackageSource,
}

impl ResolvedPackage {
    pub fn selection(&self) -> &PackageSelection {
        &self.selection
    }

    pub fn dependencies(&self) -> &BTreeMap<String, PackageSelection> {
        &self.dependencies
    }

    /// Direct source bindings for declaration packages in this resolved selection.
    pub fn package_dependencies(&self) -> impl Iterator<Item = PackageDependency> + '_ {
        self.dependencies
            .iter()
            .map(|(name, selection)| selection.dependency(name))
    }

    pub fn manifest(&self) -> &PackageManifest {
        &self.manifest
    }
}

/// Immutable exact selections for all workspace members and their dependencies.
#[derive(Debug, Clone)]
pub struct ResolvedGraph {
    /// Approved-input-relative base for projecting local selections into the lock.
    pub(crate) workspace_directory: String,
    pub(crate) packages: BTreeMap<PackageSelection, ResolvedPackage>,
    /// Portable member locators relative to the workspace root.
    pub(crate) members: BTreeMap<String, PackageSelection>,
}

impl ResolvedGraph {
    /// Resolves every member without parsing any script body.
    ///
    /// Existing valid host selections are preserved. An unavailable still-valid
    /// locked revision is an error, not permission to silently upgrade it. Local
    /// paths are mutable and their current manifests determine exact versions/edges.
    pub fn resolve(
        input: &impl InputTree,
        workspace: &WorkspaceInputs,
        hosts: &BTreeMap<String, Arc<HostSourcePackage>>,
        previous: Option<&Lockfile>,
        options: ResolutionOptions,
        limits: GraphLimits,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        resolve::resolve(input, workspace, hosts, previous, options, limits, cancel)
    }

    pub fn packages(&self) -> &BTreeMap<PackageSelection, ResolvedPackage> {
        &self.packages
    }

    pub fn members(&self) -> &BTreeMap<String, PackageSelection> {
        &self.members
    }

    /// Extracts a dependency-complete Program closure, enforcing one selection per family.
    pub fn closure(
        &self,
        root: &PackageSelection,
        cancel: &CancellationToken,
    ) -> Result<BTreeSet<PackageSelection>, PackageError> {
        let mut seen = ClosureParents::new();
        let mut families: BTreeMap<&PackageFamily, &PackageSelection> = BTreeMap::new();
        let mut pending = vec![(root, None)];
        while let Some((selection, edge)) = pending.pop() {
            cancel.check()?;
            if seen.contains_key(selection) {
                continue;
            }
            seen.insert(selection, edge);
            let package = self.packages.get(selection).ok_or_else(|| {
                PackageError::input(selection.family.name(), "missing resolved package")
            })?;
            if let Some(previous) = families.insert(&package.selection.family, selection)
                && previous != selection
            {
                return Err(PackageError::input(
                    root.family.name(),
                    format!(
                        "conflicting selections of {}: {} versus {}",
                        selection.family.name(),
                        selection_path(root, previous, &seen),
                        selection_path(root, selection, &seen),
                    ),
                ));
            }
            for (alias, dependency) in package.dependencies.iter().rev() {
                pending.push((dependency, Some((selection, alias.as_str()))));
            }
        }
        cancel.check()?;
        Ok(seen.into_keys().cloned().collect())
    }

    pub(crate) fn validate_cycles(&self, cancel: &CancellationToken) -> Result<(), PackageError> {
        validate_edges(
            self.packages
                .iter()
                .map(|(selection, package)| (selection, package.dependencies.values().collect()))
                .collect(),
            |selection| selection.family.name(),
            cancel,
        )
    }
}

type ClosureParents<'a> = BTreeMap<&'a PackageSelection, Option<(&'a PackageSelection, &'a str)>>;

fn selection_path<'a>(
    root: &PackageSelection,
    mut selection: &'a PackageSelection,
    parents: &ClosureParents<'a>,
) -> String {
    let mut path = Vec::new();
    while let Some((parent, alias)) = parents[selection] {
        path.push(format!(
            "{alias} ({} {:?})",
            selection.version, selection.revision
        ));
        selection = parent;
    }
    path.push(root.family.name().to_owned());
    path.reverse();
    path.join(" -> ")
}

/// Resolves local source packages for editor analysis, without a lock or Host catalog.
/// Nodes and importer-local edges retain exact selections across disjoint members.
/// Each member's local closure must still select at most one version per family.
/// Host requirements remain in the manifests but are not resolved graph edges. The
/// partial result cannot be passed to strict capture or lockfile construction.
pub fn resolve_local_sources(
    input: &impl InputTree,
    workspace: &WorkspaceInputs,
    limits: GraphLimits,
    cancel: &CancellationToken,
) -> Result<BTreeMap<PackageSelection, ResolvedPackage>, PackageError> {
    resolve::resolve_local(input, workspace, limits, cancel)
}

pub(crate) fn validate_edges<S: Ord>(
    edges: BTreeMap<&S, Vec<&S>>,
    name: impl Fn(&S) -> &str,
    cancel: &CancellationToken,
) -> Result<(), PackageError> {
    let mut completed = BTreeSet::new();
    for &root in edges.keys() {
        let mut active = BTreeSet::new();
        let mut trail: Vec<&S> = Vec::new();
        let mut pending = vec![(root, false)];
        while let Some((selection, exit)) = pending.pop() {
            cancel.check()?;
            if exit {
                trail.pop();
                active.remove(selection);
                completed.insert(selection);
                continue;
            }
            if completed.contains(selection) {
                continue;
            }
            if !active.insert(selection) {
                return Err(PackageError::input(
                    name(selection),
                    format!(
                        "package dependency cycle: {}",
                        trail
                            .iter()
                            .map(|entry| name(entry))
                            .chain([name(selection)])
                            .collect::<Vec<_>>()
                            .join(" -> ")
                    ),
                ));
            }
            trail.push(selection);
            pending.push((selection, true));
            let dependencies = edges
                .get(selection)
                .ok_or_else(|| PackageError::input(name(selection), "missing graph edge target"))?;
            for &dependency in dependencies.iter().rev() {
                pending.push((dependency, false));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
