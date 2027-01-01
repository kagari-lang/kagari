use crate::{
    error::PackageError,
    graph::{GraphLimits, PackageSource, ResolvedGraph, ResolvedPackage},
    host::HostSourcePackage,
    identity::{PackageSelection, SourceRevision},
    input::InputTree,
    lock::{LockedSelection, Lockfile, ResolutionOptions},
    manifest::{DependencyRequirement, DependencySource},
    path,
    workspace::{WorkspaceInputs, WorkspacePackage},
};
use kagari_base::{cancellation::CancellationToken, observe};
use semver::Version;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(super) fn resolve(
    input: &impl InputTree,
    workspace: &WorkspaceInputs,
    hosts: &BTreeMap<String, Arc<HostSourcePackage>>,
    previous: Option<&Lockfile>,
    options: ResolutionOptions,
    limits: GraphLimits,
    cancel: &CancellationToken,
) -> Result<ResolvedGraph, PackageError> {
    cancel.check()?;
    if options.locked && previous.is_none() {
        return Err(PackageError::input(
            "Kagari.lock",
            "--locked requires an existing lock",
        ));
    }
    let mut host_selections = BTreeMap::new();
    for package in hosts.values() {
        cancel.check()?;
        let selection = LockedSelection::from_host(package);
        if let Some(locked) = previous.and_then(|lock| lock.package(&selection))
            && locked.host_content.as_deref() != Some(&package.fingerprint)
        {
            return Err(PackageError::input(
                package.selection.family.name(),
                "host revision content differs from lock",
            ));
        }
        if let Some(existing) = host_selections.insert(selection, package.clone())
            && existing.fingerprint != package.fingerprint
        {
            return Err(PackageError::input(
                package.selection.family.name(),
                "host revision supplied with different content",
            ));
        }
    }
    let graph = resolve_graph(
        input,
        workspace,
        Some(HostInputs {
            preferred: hosts,
            selections: host_selections,
            previous,
        }),
        limits,
        cancel,
    )?;
    if options.locked {
        Lockfile::from_graph(&graph).check_policy(previous, options)?;
    }
    cancel.check()?;
    Ok(graph)
}

pub(super) fn resolve_local(
    input: &impl InputTree,
    workspace: &WorkspaceInputs,
    limits: GraphLimits,
    cancel: &CancellationToken,
) -> Result<BTreeMap<PackageSelection, ResolvedPackage>, PackageError> {
    Ok(resolve_graph(input, workspace, None, limits, cancel)?.packages)
}

fn resolve_graph(
    input: &impl InputTree,
    workspace: &WorkspaceInputs,
    hosts: Option<HostInputs<'_>>,
    limits: GraphLimits,
    cancel: &CancellationToken,
) -> Result<ResolvedGraph, PackageError> {
    let _stage = observe::span("input.resolve");
    let mut resolver = Resolver {
        input,
        hosts,
        limits,
        cancel,
        locals: workspace.members.clone(),
    };
    let mut pending = BTreeMap::new();
    let mut members = BTreeMap::new();
    for (directory, package) in &workspace.members {
        let resolved = local(directory, package);
        members.insert(
            path::relative(&workspace.directory, directory),
            resolved.selection.clone(),
        );
        enqueue(&mut pending, resolved)?;
    }
    let mut packages = BTreeMap::new();
    let mut edge_count = 0usize;
    while let Some((selection, mut package)) = pending.pop_first() {
        cancel.check()?;
        if packages.len() >= limits.max_packages {
            return Err(PackageError::input(
                selection.family.name(),
                "package graph exceeds limit",
            ));
        }
        let importer = if let Some(hosts) = &resolver.hosts {
            let locked = LockedSelection::from_package(&package, &workspace.directory);
            locked.validate_locator()?;
            hosts.previous.map(|_| locked)
        } else {
            None
        };
        for (alias, requirement) in &package.manifest.dependencies {
            if edge_count == limits.max_edges {
                return Err(PackageError::input(
                    &requirement.origin,
                    "dependency graph exceeds edge limit",
                ));
            }
            edge_count += 1;
            let Some(dependency) = resolver.dependency(importer.as_ref(), alias, requirement)?
            else {
                continue;
            };
            package
                .dependencies
                .insert(alias.clone(), dependency.selection.clone());
            if let Some(existing) = packages.get(&dependency.selection) {
                compatible_input(existing, &dependency)?;
            } else {
                enqueue(&mut pending, dependency)?;
            }
        }
        // A cycle can have enqueued the currently processed package again.
        pending.remove(&selection);
        packages.insert(selection, package);
    }
    let graph = ResolvedGraph {
        workspace_directory: workspace.directory.clone(),
        packages,
        members,
    };
    graph.validate_cycles(cancel)?;
    // A closure can conflict only when two exact selections exist for a family.
    let mut families = BTreeSet::new();
    let mut competing = false;
    for package in graph.packages.keys() {
        cancel.check()?;
        competing |= !families.insert(&package.family);
    }
    if competing {
        for root in graph.members.values() {
            graph.closure(root, cancel)?;
        }
    }
    cancel.check()?;
    Ok(graph)
}

struct HostInputs<'a> {
    preferred: &'a BTreeMap<String, Arc<HostSourcePackage>>,
    selections: BTreeMap<LockedSelection, Arc<HostSourcePackage>>,
    previous: Option<&'a Lockfile>,
}

struct Resolver<'a, T> {
    input: &'a T,
    hosts: Option<HostInputs<'a>>,
    limits: GraphLimits,
    cancel: &'a CancellationToken,
    locals: BTreeMap<String, WorkspacePackage>,
}

impl<T: InputTree> Resolver<'_, T> {
    fn dependency(
        &mut self,
        importer: Option<&LockedSelection>,
        alias: &str,
        requirement: &DependencyRequirement,
    ) -> Result<Option<ResolvedPackage>, PackageError> {
        self.cancel.check()?;
        let package = match &requirement.source {
            DependencySource::Path(directory) => {
                if !self.locals.contains_key(directory) {
                    let workspace = WorkspaceInputs::load(
                        self.input,
                        directory,
                        self.limits.workspace,
                        Default::default(),
                        self.cancel,
                    )?;
                    self.locals.extend(workspace.members);
                }
                let package = self.locals.get(directory).ok_or_else(|| {
                    PackageError::input(&requirement.origin, "dependency is not an owned package")
                })?;
                local(directory, package)
            }
            DependencySource::Host(key) => {
                let Some(hosts) = &self.hosts else {
                    return Ok(None);
                };
                let preferred = hosts.preferred.get(key).ok_or_else(|| {
                    PackageError::input(
                        &requirement.origin,
                        format!("host input {key} is unavailable"),
                    )
                })?;
                let mut package = preferred.clone();
                if let Some(importer) = importer
                    && let Some(edge) = hosts.previous.and_then(|lock| lock.edge(importer, alias))
                    && edge.host_key.as_deref() == Some(key)
                    && edge.package.matches_host_family(preferred)
                    && matches_requirement(
                        requirement,
                        preferred.selection.family.name(),
                        &edge.package.version,
                    )
                {
                    package = hosts
                        .selections
                        .get(&edge.package)
                        .cloned()
                        .ok_or_else(|| {
                            PackageError::input(
                                &requirement.origin,
                                "locked host input is unavailable; supply its exact revision",
                            )
                        })?;
                }
                ResolvedPackage {
                    selection: package.selection.clone(),
                    manifest: package.manifest.clone(),
                    dependencies: BTreeMap::new(),
                    source: PackageSource::Host(package),
                }
            }
        };
        if !matches_requirement(
            requirement,
            package.selection.family.name(),
            &package.selection.version,
        ) {
            return Err(PackageError::input(
                &requirement.origin,
                format!(
                    "selected {} {} does not satisfy the declared package/version requirement",
                    package.selection.family.name(),
                    package.selection.version
                ),
            ));
        }
        Ok(Some(package))
    }
}

fn local(directory: &str, package: &WorkspacePackage) -> ResolvedPackage {
    ResolvedPackage {
        selection: PackageSelection {
            family: package.family.clone(),
            version: package.manifest.version.clone(),
            revision: SourceRevision::Local,
        },
        manifest: package.manifest.clone(),
        dependencies: BTreeMap::new(),
        source: PackageSource::Local {
            directory: directory.into(),
        },
    }
}

fn matches_requirement(requirement: &DependencyRequirement, name: &str, version: &Version) -> bool {
    requirement.package == name
        && requirement
            .version
            .as_ref()
            .is_none_or(|range| range.matches(version))
}

fn enqueue(
    pending: &mut BTreeMap<PackageSelection, ResolvedPackage>,
    package: ResolvedPackage,
) -> Result<(), PackageError> {
    if let Some(existing) = pending.get(&package.selection) {
        compatible_input(existing, &package)?;
    } else {
        pending.insert(package.selection.clone(), package);
    }
    Ok(())
}

fn compatible_input(a: &ResolvedPackage, b: &ResolvedPackage) -> Result<(), PackageError> {
    let same = match (&a.source, &b.source) {
        (PackageSource::Local { directory: a }, PackageSource::Local { directory: b }) => a == b,
        (PackageSource::Host(a), PackageSource::Host(b)) => a.fingerprint == b.fingerprint,
        _ => false,
    };
    if !same {
        return Err(PackageError::input(
            a.selection.family.name(),
            "one selection identifies different acquired inputs",
        ));
    }
    Ok(())
}
