//! Portable, bounded whole-workspace lock records and explicit update policy.

mod filesystem;

use crate::{
    error::PackageError,
    graph::{PackageSource, ResolvedGraph, ResolvedPackage, validate_edges},
    host::HostPackage,
    identity::{SourceRevision, validate_source_id},
    manifest::{DependencySource, LOCK_NAME},
    path,
};
use kagari_common::cancellation::CancellationToken;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use toml::{from_str, to_string_pretty};

pub const MAX_LOCK_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOCATOR_BYTES: usize = 4096;

/// Locked prohibits graph changes; offline prohibits network acquisition.
/// All currently implemented providers are local. Frozen means both flags are true.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResolutionOptions {
    pub locked: bool,
    pub offline: bool,
}

/// An exact selection in lock coordinates, independent of local runtime identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LockedSelection {
    name: String,
    pub(crate) version: Version,
    source: LockedSource,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum LockedSource {
    Local { directory: String },
    Host { source_id: String, revision: String },
}

impl LockedSelection {
    pub(crate) fn from_package(package: &ResolvedPackage, workspace_directory: &str) -> Self {
        match &package.source {
            PackageSource::Local { directory } => Self {
                name: package.selection.family.name().into(),
                version: package.selection.version.clone(),
                source: LockedSource::Local {
                    directory: path::relative(workspace_directory, directory),
                },
            },
            PackageSource::Host(host) => Self::from_host(host),
        }
    }

    pub(crate) fn from_host(package: &HostPackage) -> Self {
        let selection = package.selection();
        let SourceRevision::Host(revision) = &selection.revision else {
            unreachable!("host package must have a host revision");
        };
        Self {
            name: selection.family.name().into(),
            version: selection.version.clone(),
            source: LockedSource::Host {
                source_id: selection.family.host_source().expect("host family").into(),
                revision: revision.clone(),
            },
        }
    }

    pub(crate) fn validate_locator(&self) -> Result<(), PackageError> {
        if let LockedSource::Local { directory } = &self.source {
            validate_locator(directory, LOCK_NAME)?;
        }
        Ok(())
    }

    pub(crate) fn matches_host_family(&self, host: &HostPackage) -> bool {
        let family = &host.selection().family;
        matches!(&self.source, LockedSource::Host { source_id, .. }
            if family.host_source() == Some(source_id.as_str()) && family.name() == self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LockedEdge {
    pub(crate) package: LockedSelection,
    pub(crate) host_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LockedPackage {
    selection: LockedSelection,
    pub(crate) host_content: Option<String>,
    dependencies: BTreeMap<String, LockedEdge>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lockfile {
    format: u32,
    packages: Vec<LockedPackage>,
    members: BTreeMap<String, LockedSelection>,
}

impl Lockfile {
    /// Projects a resolved workspace into portable lock coordinates.
    pub fn from_graph(graph: &ResolvedGraph) -> Self {
        let selections: BTreeMap<_, _> = graph
            .packages
            .iter()
            .map(|(selection, package)| {
                (
                    selection,
                    LockedSelection::from_package(package, &graph.workspace_directory),
                )
            })
            .collect();
        let mut lock = Self {
            format: 1,
            members: graph
                .members
                .iter()
                .map(|(directory, selection)| (directory.clone(), selections[selection].clone()))
                .collect(),
            packages: graph
                .packages
                .values()
                .map(|package| LockedPackage {
                    selection: selections[&package.selection].clone(),
                    host_content: match &package.source {
                        PackageSource::Local { .. } => None,
                        PackageSource::Host(host) => Some(host.fingerprint.clone()),
                    },
                    dependencies: package
                        .dependencies
                        .iter()
                        .map(|(alias, selection)| {
                            let host_key = match &package.manifest.dependencies[alias].source {
                                DependencySource::Path(_) => None,
                                DependencySource::Host(key) => Some(key.clone()),
                            };
                            (
                                alias.clone(),
                                LockedEdge {
                                    package: selections[selection].clone(),
                                    host_key,
                                },
                            )
                        })
                        .collect(),
                })
                .collect(),
        };
        lock.sort_packages();
        lock
    }

    /// Decodes bounded TOML and rejects malformed, duplicated or dangling graph records.
    pub fn parse(
        origin: &str,
        text: &str,
        cancel: &CancellationToken,
    ) -> Result<Self, PackageError> {
        cancel.check()?;
        if text.len() > MAX_LOCK_BYTES {
            return Err(PackageError::input(origin, "lock exceeds byte limit"));
        }
        let mut lock = from_str::<Self>(text).map_err(|error| PackageError::Input {
            origin: origin.into(),
            range: error.span(),
            message: error.message().into(),
        })?;
        if lock.format != 1 || lock.packages.len() > 4096 || lock.members.len() > 4096 {
            return Err(PackageError::input(
                origin,
                "unsupported lock format or graph size",
            ));
        }
        let mut selections = BTreeSet::new();
        let mut local_families = BTreeSet::new();
        let mut edges = 0usize;
        for package in &lock.packages {
            cancel.check()?;
            let selection = &package.selection;
            if !bounded_identifier(&selection.name) || !selections.insert(selection) {
                return Err(PackageError::input(
                    origin,
                    "invalid or duplicate locked selection",
                ));
            }
            edges = edges.saturating_add(package.dependencies.len());
            if edges > 16384 {
                return Err(PackageError::input(origin, "lock edge limit exceeded"));
            }
            match (&selection.source, &package.host_content) {
                (LockedSource::Local { directory }, None) => {
                    validate_locator(directory, origin)?;
                    if !local_families.insert((directory, &selection.name)) {
                        return Err(PackageError::input(origin, "duplicate locked local family"));
                    }
                }
                (
                    LockedSource::Host {
                        source_id,
                        revision,
                    },
                    Some(hash),
                ) if validate_source_id(source_id).is_ok()
                    && bounded_identifier(revision)
                    && hash.len() == 64
                    && hash
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) => {}
                _ => {
                    return Err(PackageError::input(
                        origin,
                        "invalid locked source identity, revision or integrity hash",
                    ));
                }
            }
        }
        for (member, selection) in &lock.members {
            if !matches!(&selection.source, LockedSource::Local { directory } if directory == member)
            {
                return Err(PackageError::input(
                    origin,
                    "invalid locked member locator or source",
                ));
            }
        }
        for package in &lock.packages {
            for edge in package.dependencies.values() {
                match (&edge.package.source, &edge.host_key) {
                    (LockedSource::Local { .. }, None) => {}
                    (LockedSource::Host { .. }, Some(key)) if !key.is_empty() => {}
                    _ => {
                        return Err(PackageError::input(
                            origin,
                            "locked dependency source disagrees with its target",
                        ));
                    }
                }
            }
        }
        for selection in lock.members.values().chain(
            lock.packages
                .iter()
                .flat_map(|package| package.dependencies.values().map(|edge| &edge.package)),
        ) {
            cancel.check()?;
            if !selections.contains(selection) {
                return Err(PackageError::input(
                    origin,
                    "dangling locked graph reference",
                ));
            }
        }
        validate_edges(
            lock.packages
                .iter()
                .map(|package| {
                    (
                        &package.selection,
                        package
                            .dependencies
                            .values()
                            .map(|edge| &edge.package)
                            .collect(),
                    )
                })
                .collect(),
            |selection| &selection.name,
            cancel,
        )?;
        lock.sort_packages();
        cancel.check()?;
        Ok(lock)
    }

    pub fn encode(&self) -> Result<String, PackageError> {
        to_string_pretty(self)
            .map_err(|error| PackageError::input("Kagari.lock", error.to_string()))
    }

    pub(crate) fn edge(&self, importer: &LockedSelection, alias: &str) -> Option<&LockedEdge> {
        // Local manifest versions may change without invalidating a host pin.
        let package = self.packages.iter().find(|package| {
            match (&package.selection.source, &importer.source) {
                (LockedSource::Local { directory: a }, LockedSource::Local { directory: b }) => {
                    a == b && package.selection.name == importer.name
                }
                _ => &package.selection == importer,
            }
        })?;
        package.dependencies.get(alias)
    }

    pub(crate) fn package(&self, selection: &LockedSelection) -> Option<&LockedPackage> {
        self.packages
            .binary_search_by(|package| package.selection.cmp(selection))
            .ok()
            .map(|index| &self.packages[index])
    }

    fn sort_packages(&mut self) {
        self.packages
            .sort_unstable_by(|a, b| a.selection.cmp(&b.selection));
    }

    pub(crate) fn check_policy(
        &self,
        previous: Option<&Self>,
        options: ResolutionOptions,
    ) -> Result<(), PackageError> {
        if options.locked && previous != Some(self) {
            return Err(PackageError::input(
                "Kagari.lock",
                "--locked requires an existing unchanged whole-workspace lock",
            ));
        }
        Ok(())
    }
}

fn bounded_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

fn validate_locator(directory: &str, origin: &str) -> Result<(), PackageError> {
    if directory.len() > MAX_LOCATOR_BYTES
        || directory.chars().any(char::is_control)
        || path::locator(directory, origin)? != directory
    {
        return Err(PackageError::input(
            origin,
            "invalid locked package locator",
        ));
    }
    Ok(())
}
