//! Immutable package bindings supplied to source analysis, without acquisition policy.

use kagari_common::{identifier::is_package_alias, identity::PackageId};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Display, Formatter},
};
use thiserror::Error;

/// Opaque digest of an exact package selection, not of source text or import aliases.
/// Package acquisition computes it; source analysis only retains and compares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PackageSelectionFingerprint([u8; 32]);

impl From<[u8; 32]> for PackageSelectionFingerprint {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl Display for PackageSelectionFingerprint {
    /// Writes the digest as 64 lowercase hexadecimal characters.
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// One package's direct import aliases and optional selection identity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageScope {
    /// Importer-local alias → canonical target package ID.
    /// In `Kagari.toml`'s `[dependencies]`, `rules = { package = "combat-rules", … }`
    /// contributes the key `rules`, not `combat-rules` or a source path.
    pub dependency_aliases: BTreeMap<String, PackageId>,
    /// Absent when the caller supplies bindings without a resolved source package.
    pub selection_fingerprint: Option<PackageSelectionFingerprint>,
}

/// Immutable direct package bindings retained by source snapshots and their query results.
/// A package may have a lookup scope without owning a physical root document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageEnvironment {
    scopes: BTreeMap<PackageId, PackageScope>,
    standard_library: bool,
}

/// A package graph that cannot be retained as a source analysis environment.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PackageEnvironmentError {
    #[error("package environment exceeds package limit")]
    PackageLimitExceeded,
    #[error("package identity must not be empty")]
    EmptyPackageIdentity,
    #[error("package environment exceeds edge limit")]
    EdgeLimitExceeded,
    #[error("invalid package dependency alias {alias:?}")]
    InvalidAlias { alias: String },
    #[error("missing package for dependency {alias}")]
    MissingDependency { alias: String, target: PackageId },
    #[error("package dependency cycle at {}", .package.0)]
    DependencyCycle { package: PackageId },
}

impl PackageEnvironment {
    /// Validates a closed, bounded, acyclic graph for a strict package selection.
    /// Acquisition separately checks versions, locks and source roots.
    pub fn new(scopes: BTreeMap<PackageId, PackageScope>) -> Result<Self, PackageEnvironmentError> {
        let environment = Self::from_projection(scopes)?;
        environment.validate_acyclic()?;
        Ok(environment)
    }

    /// Validates a bounded lookup projection, allowing reciprocal edges and rootless packages.
    /// Every alias must be valid and target a package in the map; omit unavailable edges.
    /// This does not validate that a graph is suitable for strict package acquisition.
    pub fn from_projection(
        scopes: BTreeMap<PackageId, PackageScope>,
    ) -> Result<Self, PackageEnvironmentError> {
        if scopes.len() > 4096 {
            return Err(PackageEnvironmentError::PackageLimitExceeded);
        }
        let mut edge_count = 0usize;
        for (package, scope) in &scopes {
            if package.0.is_empty() {
                return Err(PackageEnvironmentError::EmptyPackageIdentity);
            }
            for (alias, target) in &scope.dependency_aliases {
                edge_count += 1;
                if edge_count > 16384 {
                    return Err(PackageEnvironmentError::EdgeLimitExceeded);
                }
                if !is_package_alias(alias) {
                    return Err(PackageEnvironmentError::InvalidAlias {
                        alias: alias.clone(),
                    });
                }
                if !scopes.contains_key(target) {
                    return Err(PackageEnvironmentError::MissingDependency {
                        alias: alias.clone(),
                        target: target.clone(),
                    });
                }
            }
        }
        Ok(Self {
            scopes,
            standard_library: false,
        })
    }

    fn validate_acyclic(&self) -> Result<(), PackageEnvironmentError> {
        let mut complete = BTreeSet::new();
        for root in self.scopes.keys() {
            let mut active = BTreeSet::new();
            let mut pending = vec![(root, false)];
            while let Some((package, exit)) = pending.pop() {
                if exit {
                    active.remove(package);
                    complete.insert(package);
                    continue;
                }
                if complete.contains(package) {
                    continue;
                }
                if !active.insert(package) {
                    return Err(PackageEnvironmentError::DependencyCycle {
                        package: package.clone(),
                    });
                }
                pending.push((package, true));
                pending.extend(
                    self.scopes[package]
                        .dependency_aliases
                        .values()
                        .map(|target| (target, false)),
                );
            }
        }
        Ok(())
    }

    /// Opts this source selection into the optional bundled standard library.
    ///
    /// The capture must supply the authored module with package ID `std` and path
    /// `["prelude"]`. HIR reserves the `std` alias and imports that module's public
    /// bindings implicitly, except within `kagari-core`, `kagari-alloc` and `std`.
    /// An explicit `std` alias for an eligible package must target `std`. This cannot
    /// be combined with HIR's legacy per-module import scopes.
    /// This does not load documents, change explicit package scopes or install native bindings.
    pub fn with_standard_library(mut self) -> Self {
        self.standard_library = true;
        self
    }

    /// Whether this capture explicitly selects the bundled standard library.
    pub fn standard_library_enabled(&self) -> bool {
        self.standard_library
    }

    pub fn scopes(&self) -> &BTreeMap<PackageId, PackageScope> {
        &self.scopes
    }

    pub fn scope(&self, package: &PackageId) -> Option<&PackageScope> {
        self.scopes.get(package)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_binding_needs_a_name_even_when_the_target_exists() {
        let target = PackageId("Self".into());
        for alias in ["Self", "_"] {
            let importer = PackageScope {
                dependency_aliases: [(alias.into(), target.clone())].into(),
                ..Default::default()
            };
            let scopes = [
                (PackageId("app".into()), importer),
                (target.clone(), PackageScope::default()),
            ]
            .into();
            assert_eq!(
                PackageEnvironment::from_projection(scopes),
                Err(PackageEnvironmentError::InvalidAlias {
                    alias: alias.into()
                })
            );
        }
    }

    #[test]
    fn lookup_requires_closed_endpoints_but_strict_selection_also_rejects_cycles() {
        let app = PackageId("app".into());
        let dep = PackageId("dep".into());
        let scope = PackageScope {
            dependency_aliases: [("dep".into(), dep.clone())].into(),
            ..Default::default()
        };
        assert_eq!(
            PackageEnvironment::from_projection([(app.clone(), scope.clone())].into()),
            Err(PackageEnvironmentError::MissingDependency {
                alias: "dep".into(),
                target: dep.clone(),
            })
        );
        let back_edge = PackageScope {
            dependency_aliases: [("app".into(), app.clone())].into(),
            ..Default::default()
        };
        let scopes = BTreeMap::from([(app.clone(), scope), (dep.clone(), back_edge)]);
        let projection = PackageEnvironment::from_projection(scopes.clone()).unwrap();
        assert_eq!(
            projection.scope(&app).unwrap().dependency_aliases["dep"],
            dep
        );
        assert_eq!(
            projection.scope(&dep).unwrap().dependency_aliases["app"],
            app
        );
        assert_eq!(
            PackageEnvironment::new(scopes),
            Err(PackageEnvironmentError::DependencyCycle { package: app })
        );
    }

    #[test]
    fn lookup_projection_enforces_identity_and_size_limits() {
        let empty = [(PackageId(String::new()), PackageScope::default())].into();
        assert_eq!(
            PackageEnvironment::from_projection(empty),
            Err(PackageEnvironmentError::EmptyPackageIdentity)
        );
        let packages = (0..=4096)
            .map(|index| (PackageId(format!("pkg{index}")), PackageScope::default()))
            .collect();
        assert_eq!(
            PackageEnvironment::from_projection(packages),
            Err(PackageEnvironmentError::PackageLimitExceeded)
        );
        let app = PackageId("app".into());
        let dense = PackageScope {
            dependency_aliases: (0..=16384)
                .map(|index| (format!("dep{index}"), app.clone()))
                .collect(),
            ..Default::default()
        };
        assert_eq!(
            PackageEnvironment::from_projection([(app, dense)].into()),
            Err(PackageEnvironmentError::EdgeLimitExceeded)
        );
    }
}
